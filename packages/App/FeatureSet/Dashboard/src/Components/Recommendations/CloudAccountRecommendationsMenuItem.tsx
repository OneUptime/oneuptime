import React, { FunctionComponent, ReactElement, useState } from "react";
import useAsyncEffect from "use-async-effect";
import IconProp from "Common/Types/Icon/IconProp";
import Link from "Common/Types/Link";
import ObjectID from "Common/Types/ObjectID";
import { BadgeType } from "Common/UI/Components/Badge/Badge";
import SideMenuItem from "Common/UI/Components/SideMenu/SideMenuItem";
import { useRecommendationsChangedCount } from "./RecommendationsChanged";

export interface ComponentProps {
  link: Link;
  // The CloudAccount row whose resources are counted.
  accountId: ObjectID;
  icon?: IconProp | undefined;
}

/*
 * A cloud account's Recommendations entry, with a count of the monitors
 * still to set up on its resources - worked out exactly as the tab behind
 * it works it out (CloudAccountRecommendationData, then
 * CloudAccountRecommendationPlan), so the two never disagree, and able to
 * reach zero: created and dismissed recommendations are not counted, so a
 * cleared count reads as no badge at all.
 *
 * Every failure is swallowed and the entry renders with no badge, as
 * RecommendationsSideMenuItem's does: the page behind it works either way.
 */
const CloudAccountRecommendationsMenuItem: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const [count, setCount] = useState<number | undefined>(undefined);
  // Counted again when the page beside it sets some up.
  const changes: number = useRecommendationsChangedCount();

  useAsyncEffect(async () => {
    /*
     * Its module comes with the first count, not with the page (#12704):
     * the count is built from every monitor type's alert templates.
     */
    try {
      const { countAvailableCloudAccountRecommendations } = await import(
        "./CloudAccountRecommendationsMenuCount"
      );
      const available: number | undefined =
        await countAvailableCloudAccountRecommendations(props.accountId);

      if (available !== undefined) {
        setCount(available);
      }
    } catch {
      // Badge simply won't show a count. The page behind it still works.
    }
  }, [props.accountId.toString(), changes]);

  return (
    <SideMenuItem
      link={props.link}
      icon={props.icon || IconProp.Sparkles}
      // Zero is no badge: a cleared count should look cleared.
      badge={count ? count : undefined}
      badgeType={BadgeType.WARNING}
    />
  );
};

export default CloudAccountRecommendationsMenuItem;
