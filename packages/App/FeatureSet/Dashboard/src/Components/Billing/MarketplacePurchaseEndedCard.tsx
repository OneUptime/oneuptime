import { MarketplacePurchaseEndedCopy } from "./MarketplacePurchaseEnded";
import CloudMarketplace, {
  CloudMarketplaceUtil,
} from "Common/Types/Marketplace/CloudMarketplace";
import Card from "Common/UI/Components/Card/Card";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * On the Billing page of a project whose cloud marketplace purchase has
 * ended (Components/Billing/MarketplacePurchaseEnded): that it has, and what
 * its owner can do to have the project paid for again.
 */

export interface ComponentProps {
  marketplace: CloudMarketplace;
}

const MarketplacePurchaseEndedCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const marketplace: string = CloudMarketplaceUtil.getDisplayName(
    props.marketplace,
  );

  return (
    <Card
      title={translator.translateTemplate(MarketplacePurchaseEndedCopy.title, {
        marketplace,
      })}
      description={
        props.marketplace === CloudMarketplace.Vercel
          ? translator.translateText(MarketplacePurchaseEndedCopy.payByCardOnly)
          : translator.translateTemplate(
              MarketplacePurchaseEndedCopy.buyAgainOrPayByCard,
              { marketplace },
            )
      }
    />
  );
};

export default MarketplacePurchaseEndedCard;
