import React, { FunctionComponent, ReactElement, useState } from "react";
import useAsyncEffect from "use-async-effect";
import SideMenuItem from "Common/UI/Components/SideMenu/SideMenuItem";
import { BadgeType } from "Common/UI/Components/Badge/Badge";
import IconProp from "Common/Types/Icon/IconProp";
import Link from "Common/Types/Link";
import ObjectID from "Common/Types/ObjectID";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { useRecommendationsChangedCount } from "./RecommendationsChanged";

export interface ComponentProps {
  link: Link;
  resourceType: MonitorRecommendationResourceType;
  resourceId: ObjectID;
  icon?: IconProp | undefined;
}

/*
 * The Recommendations side-menu entry, with a count of what still needs doing.
 *
 * It cannot use `CountModelSideMenuItem` — that counts rows in one table, and
 * this number is not stored anywhere. It is the catalog (a constant) minus the
 * monitors that already cover a recommendation (a fingerprint diff) minus what
 * the team dismissed (a table). The whole point of the badge is that it can
 * reach zero: a badge showing the catalog size would read the same forever and
 * would be ignored within a week.
 *
 * Every failure path here is swallowed and renders the item with no badge.
 * A side-menu entry that disappears, or a red error where a number should be,
 * is a much worse outcome than a missing count — the page behind it works
 * either way.
 */
const RecommendationsSideMenuItem: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const [count, setCount] = useState<number | undefined>(undefined);
  // Counted again when the page beside it sets up or dismisses some.
  const changes: number = useRecommendationsChangedCount();

  useAsyncEffect(async () => {
    /*
     * Its module comes with the first count, not with the page (#12704):
     * the count is built from the resource type's alert templates, which
     * it loads then (#12734).
     */
    try {
      const { countActionableRecommendations } = await import(
        "./RecommendationsSideMenuCount"
      );
      const actionable: number | undefined =
        await countActionableRecommendations({
          resourceType: props.resourceType,
          resourceId: props.resourceId,
        });

      if (actionable !== undefined) {
        setCount(actionable);
      }
    } catch {
      // Badge simply won't show a count. The page behind it still works.
    }
  }, [props.resourceType, props.resourceId.toString(), changes]);

  return (
    <SideMenuItem
      link={props.link}
      icon={props.icon || IconProp.Sparkles}
      /*
       * Zero is rendered as no badge rather than as "0". A cleared count
       * should look cleared.
       */
      badge={count ? count : undefined}
      badgeType={BadgeType.WARNING}
    />
  );
};

export default RecommendationsSideMenuItem;
