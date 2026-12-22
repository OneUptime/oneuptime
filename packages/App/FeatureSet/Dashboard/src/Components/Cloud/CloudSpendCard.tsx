import Route from "Common/Types/API/Route";
import { getFigure } from "Common/UI/Components/EmptyFigure/EmptyFigure";
import {
  CloudAccountCostSummary,
  CloudCostTotals,
} from "Common/Types/Cloud/CloudCost";
import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
import IconProp from "Common/Types/Icon/IconProp";
import Card from "Common/UI/Components/Card/Card";
import Icon from "Common/UI/Components/Icon/Icon";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import AppLink from "../AppLink/AppLink";
import RankedBars, { RankedBarItem } from "../SecurityOverview/RankedBars";
import { CloudCostShare, mergeCloudTopServices } from "./CloudCostReads";
import CloudCostSetupSteps, {
  getCloudCostSetupProviders,
} from "./CloudCostSetupSteps";
import {
  COSTS_CONVERTED_NOTE,
  COSTS_QUEUED_NOTE,
  LAST_MONTH,
  PROJECTED_MONTH,
  SO_FAR_THIS_MONTH,
  formatCloudMoney,
  hasCloudCosts,
  hasConvertedCloudCosts,
} from "./CloudCostWords";
import { CloudAccountRow } from "./UseCloudAccounts";
import { CloudCostBasis } from "Common/Types/Cloud/CloudCostBasis";
import { CloudCostBasisPill } from "./CloudCostBasis";

/*
 * Cloud Overview's Spend: what the accounts cost this month so far, what
 * the month is on course for and what last month came to, then the
 * services that cost the most - with the way to Costs, where all of it is
 * broken down. Before any account's costs are read it says what each cloud
 * needs for them to be.
 */

export const SPEND_CARD_TITLE: string = translationKey("Spend");
export const SPEND_CARD_DESCRIPTION: string = translationKey(
  "What your accounts cost, from each cloud's own billing.",
);
export const SPEND_CARD_NOT_READ: string = translationKey(
  "No account's costs are read yet. Each cloud needs one thing first:",
);
export const TOP_SERVICES_TITLE: string = translationKey(
  "Top services this month",
);
export const NO_SERVICES_YET: string = translationKey(
  "No service has cost anything this month yet.",
);
export const VIEW_COSTS: string = translationKey("View costs");
// The services the card lists: the few that cost the most.
export const SPEND_CARD_SERVICES_SHOWN: number = 5;

export interface ComponentProps {
  accounts: Array<CloudAccountRow>;
  costs: CloudCostTotals;
  costsRoute: Route;
  // The cost basis the figures are on, named on the card.
  basis?: CloudCostBasis | undefined;
}

export const CloudCostFigure: FunctionComponent<{
  label: string;
  value: string;
  testId: string;
}> = (props: {
  label: string;
  value: string;
  testId: string;
}): ReactElement => {
  const translator: Translator = useTranslator();

  /*
   * Its label at the top and its figure at the foot of the row's height, so
   * three figures side by side line up when one label takes two lines -
   * German's "Bisher in diesem Monat" beside "Voraussichtlich".
   */
  return (
    <div
      className="flex min-w-0 flex-col justify-between"
      data-testid={props.testId}
    >
      <dt className="text-xs font-medium text-gray-500">
        {translator.translateText(props.label)}
      </dt>
      <dd className="mt-1 break-words text-lg font-semibold text-gray-900">
        <bdi>{getFigure(props.value)}</bdi>
      </dd>
    </div>
  );
};

export const CloudCardFooterLink: FunctionComponent<{
  to: Route;
  text: string;
  testId: string;
}> = (props: { to: Route; text: string; testId: string }): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div className="mt-5">
      <AppLink
        to={props.to}
        dataTestId={props.testId}
        className="inline-flex items-center gap-1 text-sm font-medium text-indigo-600 hover:text-indigo-700"
      >
        <span>{translator.translateText(props.text)}</span>
        {/* Icon turns an arrow round for a page read right to left. */}
        <Icon icon={IconProp.ArrowRight} className="h-3.5 w-3.5" />
      </AppLink>
    </div>
  );
};

const CloudSpendCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const costs: CloudCostTotals = props.costs;

  if (!hasCloudCosts(costs)) {
    // The clouds with a step to take: none when every account is queued.
    const setupProviders: Array<CloudProvider> = getCloudCostSetupProviders(
      props.accounts,
    );

    return (
      <Card title={SPEND_CARD_TITLE} description={SPEND_CARD_DESCRIPTION}>
        <div data-testid="cloud-spend-card" data-state="not-read">
          {setupProviders.length > 0 ? (
            <>
              <p className="mb-4 text-sm text-gray-600">
                {translator.translateText(SPEND_CARD_NOT_READ)}
              </p>
              <CloudCostSetupSteps kind="costs" providers={setupProviders} />
            </>
          ) : (
            <p
              className="text-sm text-gray-600"
              data-testid="cloud-spend-card-queued"
            >
              {translator.translateText(COSTS_QUEUED_NOTE)}
            </p>
          )}
          <CloudCardFooterLink
            to={props.costsRoute}
            text={VIEW_COSTS}
            testId="cloud-spend-card-link"
          />
        </div>
      </Card>
    );
  }

  const money: (amount: number) => string = (amount: number): string => {
    return formatCloudMoney({ amount, currency: costs.currency, translator });
  };

  const services: Array<CloudCostShare> = mergeCloudTopServices({
    summaries: props.accounts.map(
      (account: CloudAccountRow): CloudAccountCostSummary | null => {
        return account.costSummary;
      },
    ),
    currency: costs.currency,
    top: SPEND_CARD_SERVICES_SHOWN,
  });

  return (
    <Card
      title={SPEND_CARD_TITLE}
      description={SPEND_CARD_DESCRIPTION}
      rightElement={
        props.basis ? <CloudCostBasisPill basis={props.basis} /> : undefined
      }
    >
      <div data-testid="cloud-spend-card" data-state="read">
        {/*
         * Three figures in a row while the card has the room, one under
         * another on a phone: by the card's width, not the window's.
         */}
        <div className="[container-type:inline-size]">
          <dl className="grid grid-cols-1 gap-4 [@container(min-width:22rem)]:grid-cols-3">
            <CloudCostFigure
              label={SO_FAR_THIS_MONTH}
              value={money(costs.monthToDate)}
              testId="cloud-spend-month-to-date"
            />
            <CloudCostFigure
              label={PROJECTED_MONTH}
              value={money(costs.projectedMonth)}
              testId="cloud-spend-projected"
            />
            <CloudCostFigure
              label={LAST_MONTH}
              value={money(costs.lastMonth)}
              testId="cloud-spend-last-month"
            />
          </dl>
          {hasConvertedCloudCosts(costs) ? (
            // Some account's costs are its cloud's conversion to US dollars.
            <p
              className="mt-3 text-xs text-gray-500"
              data-testid="cloud-spend-converted-note"
            >
              {translator.translateText(COSTS_CONVERTED_NOTE)}
            </p>
          ) : (
            <></>
          )}
        </div>
        <div className="mt-6">
          <div className="mb-3 text-xs font-medium uppercase tracking-wider text-gray-500">
            {translator.translateText(TOP_SERVICES_TITLE)}
          </div>
          <div data-testid="cloud-spend-services">
            <RankedBars
              emptyText={NO_SERVICES_YET}
              items={services.map((share: CloudCostShare): RankedBarItem => {
                return {
                  key: share.key,
                  label: <bdi>{share.key}</bdi>,
                  title: share.key,
                  count: share.amount,
                  countText: money(share.amount),
                };
              })}
            />
          </div>
        </div>
        <CloudCardFooterLink
          to={props.costsRoute}
          text={VIEW_COSTS}
          testId="cloud-spend-card-link"
        />
      </div>
    </Card>
  );
};

export default CloudSpendCard;
