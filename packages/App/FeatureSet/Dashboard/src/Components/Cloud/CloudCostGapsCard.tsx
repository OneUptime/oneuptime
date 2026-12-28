import Route from "Common/Types/API/Route";
import { Gray500, Red, Yellow } from "Common/Types/BrandColors";
import {
  CloudCostState,
  getCloudAccountCostSummaryInCurrency,
} from "Common/Types/Cloud/CloudCost";
import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
import Color from "Common/Types/Color";
import OneUptimeDate from "Common/Types/Date";
import Card from "Common/UI/Components/Card/Card";
import Pill from "Common/UI/Components/Pill/Pill";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import AppLink from "../AppLink/AppLink";
import { READ_THE_GUIDE } from "./CloudCostSetupSteps";
import {
  COST_SETUP_DOCS_PATHS,
  COST_SETUP_STEPS,
  COST_STATE_LABELS,
  SAVINGS_SETUP_DOCS_PATHS,
  SAVINGS_SETUP_STEPS,
  getCloudQueuedCostsLine,
} from "./CloudCostWords";
import { cloudConnectionDocsUrl } from "./Connect/CloudConnectApi";
import CloudConnectionLogo from "./Connect/CloudConnectionLogo";
import { CloudAccountRow } from "./UseCloudAccounts";

/*
 * The accounts left out of the figures above them, each with why: costs
 * (or ways to spend less) its cloud would not give - in the cloud's own
 * words, with what to do - not read yet, or billed in another currency
 * than the one the figures are in, and - for figures in US dollars - not
 * converted to them by its cloud (#12585). So an account that is left out
 * is never read as one that costs nothing, or has nothing to save.
 */

/*
 * Under figures: the accounts they leave out - one whose costs are not read,
 * or one billed in another currency, whose costs are read but never summed
 * in - so the title says left out, not "not read".
 */
export const COST_GAPS_TITLE: string = translationKey("Accounts left out");
export const COST_GAPS_DESCRIPTION: string = translationKey(
  "Their costs are not in the figures above. Each says why.",
);
// Before any account's are read: none is left out of figures, none are read.
export const COST_GAPS_NONE_READ_TITLE: string = translationKey(
  "Accounts whose costs are not read",
);
export const SAVINGS_GAPS_TITLE: string = translationKey(
  "Accounts whose recommendations are not read",
);
export const SAVINGS_GAPS_DESCRIPTION: string = translationKey(
  "Their ways to spend less are left out until they are.",
);
// Before any account's are read there are no figures to be left out of.
export const COST_GAPS_NONE_READ_DESCRIPTION: string = translationKey(
  "Why each account's costs are not read yet, and what to do.",
);
export const SAVINGS_GAPS_NONE_READ_DESCRIPTION: string = translationKey(
  "Why each account's recommendations are not read yet, and what to do.",
);
export const WAITING_FOR_FIRST_READ: string = translationKey(
  "Waiting for the first read",
);
export const BILLED_IN_ANOTHER_CURRENCY: string = translationKey(
  "Billed in {{currency}}",
);
export const ANOTHER_CURRENCY_NOTE: string = translationKey(
  "The figures above are in {{currency}}, the currency most of your accounts are billed in.",
);
/*
 * Figures in US dollars that count accounts billed in another currency, as
 * their clouds converted them: how an account is counted, which is true of
 * each one left out whatever keeps its cloud from giving dollars.
 */
export const ANOTHER_CURRENCY_CONVERTED_NOTE: string = translationKey(
  "The figures above are in US dollars. An account billed in another currency is counted when its cloud also gives its costs in US dollars.",
);

export type CloudCostGapKind = "costs" | "savings";

export interface CloudCostGapRow {
  account: CloudAccountRow;
  // Why it is left out: its state, waiting for a first read, or its currency.
  reason: CloudCostState | "waiting" | "currency";
  message: string;
  // The currency it is billed in, when that is why.
  currency?: string | undefined;
  // Queued: when its costs are read.
  nextReadAt?: string | undefined;
}

export function getCloudCostGapRows(data: {
  accounts: Array<CloudAccountRow>;
  // The currency the figures are in.
  currency: string;
  kind: CloudCostGapKind;
}): Array<CloudCostGapRow> {
  const rows: Array<CloudCostGapRow> = [];

  for (const account of data.accounts) {
    const summary: {
      state: CloudCostState;
      message?: string | undefined;
      currency: string;
      nextReadAt?: string | undefined;
    } | null =
      data.kind === "costs" ? account.costSummary : account.savingsSummary;

    if (!summary) {
      // An account no connection reads is said so on its own pages.
      if (account.hasConnection) {
        rows.push({ account, reason: "waiting", message: "" });
      }
      continue;
    }

    if (summary.state !== CloudCostState.Reading) {
      rows.push({
        account,
        reason: summary.state,
        message: summary.message || "",
        ...(summary.state === CloudCostState.Queued
          ? { nextReadAt: summary.nextReadAt }
          : {}),
      });
      continue;
    }

    /*
     * Billed in another currency: left out, unless the figures are in US
     * dollars and its cloud converted its costs to them.
     */
    if (
      data.kind === "costs" &&
      account.costSummary &&
      !getCloudAccountCostSummaryInCurrency(account.costSummary, data.currency)
    ) {
      rows.push({
        account,
        reason: "currency",
        message: "",
        currency: summary.currency,
      });
    }
  }

  return rows;
}

// A queued account is waiting its turn, not failing: grey, as waiting is.
const GAP_COLORS: Readonly<Record<CloudCostGapRow["reason"], Color>> = {
  [CloudCostState.Reading]: Gray500,
  [CloudCostState.NotAllowed]: Yellow,
  [CloudCostState.NotSetUp]: Yellow,
  [CloudCostState.Failed]: Red,
  [CloudCostState.Queued]: Gray500,
  waiting: Gray500,
  currency: Gray500,
};

export interface ComponentProps {
  rows: Array<CloudCostGapRow>;
  kind: CloudCostGapKind;
  currency: string;
  // No account's are read: there are no figures above to be left out of.
  isNothingRead?: boolean | undefined;
  /*
   * The figures count an account billed in another currency, in US dollars
   * as its cloud converted it (hasConvertedCloudCosts).
   */
  hasConvertedCosts?: boolean | undefined;
}

// What the figures are in, said over the accounts left out by their currency.
export function getCloudCostGapsCurrencyNote(data: {
  currency: string;
  hasConvertedCosts: boolean;
  translator: Translator;
}): string {
  if (data.hasConvertedCosts) {
    return (
      data.translator.translateText(ANOTHER_CURRENCY_CONVERTED_NOTE) ||
      ANOTHER_CURRENCY_CONVERTED_NOTE
    );
  }

  return data.translator.translateTemplate(ANOTHER_CURRENCY_NOTE, {
    currency: data.currency,
  });
}

export function getCloudCostGapsTitle(data: {
  kind: CloudCostGapKind;
  isNothingRead: boolean;
}): string {
  if (data.kind === "savings") {
    return SAVINGS_GAPS_TITLE;
  }

  return data.isNothingRead ? COST_GAPS_NONE_READ_TITLE : COST_GAPS_TITLE;
}

export function getCloudCostGapsDescription(data: {
  kind: CloudCostGapKind;
  isNothingRead: boolean;
}): string {
  if (data.isNothingRead) {
    return data.kind === "costs"
      ? COST_GAPS_NONE_READ_DESCRIPTION
      : SAVINGS_GAPS_NONE_READ_DESCRIPTION;
  }

  return data.kind === "costs"
    ? COST_GAPS_DESCRIPTION
    : SAVINGS_GAPS_DESCRIPTION;
}

const CloudCostGapsCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  if (props.rows.length === 0) {
    return <></>;
  }

  const steps: Readonly<Record<CloudProvider, string>> =
    props.kind === "costs" ? COST_SETUP_STEPS : SAVINGS_SETUP_STEPS;
  const docs: Readonly<Record<CloudProvider, string>> =
    props.kind === "costs" ? COST_SETUP_DOCS_PATHS : SAVINGS_SETUP_DOCS_PATHS;
  const hasOtherCurrency: boolean = props.rows.some(
    (row: CloudCostGapRow): boolean => {
      return row.reason === "currency";
    },
  );

  return (
    <Card
      title={getCloudCostGapsTitle({
        kind: props.kind,
        isNothingRead: Boolean(props.isNothingRead),
      })}
      description={getCloudCostGapsDescription({
        kind: props.kind,
        isNothingRead: Boolean(props.isNothingRead),
      })}
    >
      <div data-testid={`cloud-${props.kind}-gaps`}>
        {hasOtherCurrency ? (
          <p
            className="mb-3 text-sm text-gray-600"
            data-testid="cloud-cost-gaps-currency-note"
          >
            {getCloudCostGapsCurrencyNote({
              currency: props.currency,
              hasConvertedCosts: Boolean(props.hasConvertedCosts),
              translator,
            })}
          </p>
        ) : (
          <></>
        )}
        <ul className="-mt-3 divide-y divide-gray-100">
          {props.rows.map((row: CloudCostGapRow): ReactElement => {
            const provider: CloudProvider = row.account
              .provider as CloudProvider;
            const step: string | undefined =
              row.reason === CloudCostState.NotAllowed ||
              row.reason === CloudCostState.NotSetUp
                ? steps[provider]
                : undefined;
            /*
             * In the reader's words, whichever it is, so the badge draws it
             * as given (#8067): the currency's sentence is worded here.
             */
            const label: string =
              row.reason === "waiting"
                ? translator.translateText(WAITING_FOR_FIRST_READ) ||
                  WAITING_FOR_FIRST_READ
                : row.reason === "currency"
                  ? translator.translateTemplate(BILLED_IN_ANOTHER_CURRENCY, {
                      currency: row.currency || "",
                    })
                  : translator.translateText(COST_STATE_LABELS[row.reason]) ||
                    COST_STATE_LABELS[row.reason];

            return (
              <li
                key={row.account.id.toString()}
                className="flex items-start gap-3 py-3"
                data-testid="cloud-cost-gap"
                data-reason={row.reason}
              >
                <CloudConnectionLogo
                  provider={row.account.provider}
                  size="sm"
                />
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                    <AppLink
                      to={RouteUtil.populateRouteParams(
                        RouteMap[PageMap.CLOUD_ACCOUNT_VIEW_COSTS] as Route,
                        { modelId: row.account.id },
                      )}
                      className="min-w-0 break-words text-sm font-medium text-gray-900 hover:underline"
                    >
                      {row.account.name || row.account.accountId}
                    </AppLink>
                    <Pill
                      text={label}
                      isUserContent={true}
                      color={GAP_COLORS[row.reason]}
                    />
                  </div>
                  {row.reason === CloudCostState.Queued ? (
                    // Why it waits and when it is read, in the reader's words and time.
                    <p
                      className="mt-1 text-xs text-gray-600"
                      data-testid="cloud-cost-gap-queued"
                    >
                      {getCloudQueuedCostsLine({
                        nextReadAt: row.nextReadAt,
                        now: OneUptimeDate.getCurrentDate(),
                        translator,
                      })}
                    </p>
                  ) : row.message ? (
                    /*
                     * The cloud's own words, nearly always English: in their
                     * own direction (dir="auto"), so on a page read right to
                     * left the third line's ellipsis cuts their end, not
                     * their start.
                     */
                    <p
                      dir="auto"
                      className="mt-1 line-clamp-3 break-words text-xs text-gray-600"
                      data-testid="cloud-cost-gap-message"
                    >
                      {row.message}
                    </p>
                  ) : (
                    <></>
                  )}
                  {step ? (
                    <p className="mt-1 text-xs text-gray-600">
                      {translator.translateText(step)}{" "}
                      <a
                        href={cloudConnectionDocsUrl(docs[provider]).toString()}
                        target="_blank"
                        rel="noopener noreferrer"
                        className="font-medium text-indigo-600 hover:text-indigo-700"
                      >
                        {translator.translateText(READ_THE_GUIDE)}
                      </a>
                    </p>
                  ) : (
                    <></>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      </div>
    </Card>
  );
};

export default CloudCostGapsCard;
