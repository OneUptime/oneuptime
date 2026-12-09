import EnterpriseFeatureUpgrade, {
  ComponentProps as EnterpriseFeatureUpgradeProps,
} from "../Components/EnterpriseEdition/EnterpriseFeatureUpgrade";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import { EnterprisePluginComponent } from "./EnterprisePlugins";
import { IS_ENTERPRISE_EDITION } from "Common/UI/Config";
import React, { FunctionComponent, ReactElement, Suspense } from "react";

/*
 * What a core admin shell renders in place of an enterprise screen: the ee
 * plugin when this is the Enterprise Edition AND this build includes it, the
 * upsell card otherwise.
 *
 *   const HealthRedis: FunctionComponent = (): ReactElement => {
 *     return (
 *       <EnterprisePluginPage
 *         plugin={getAdminDashboardPlugins().HealthRedis}
 *         renderUpsell={() => <EnterpriseHealthUpgrade featureName="..." />}
 *       />
 *     );
 *   };
 *
 * The admin dashboard is an instance-level surface with no project or plan, so
 * the default rule is the effective edition the server writes into env.js
 * (true only when the ee code is loaded). A lapsed license does not change it:
 * the ee screens stay reachable and explain the license themselves - the
 * Health screens with a license-required notice in place of the data their
 * API refuses (402).
 *
 * The plugin is usually React.lazy, so it renders inside Suspense and the ee
 * chunk downloads the first time the screen opens.
 */

type UpsellProps =
  | {
      // Show the shared enterprise card with these props.
      upsell: EnterpriseFeatureUpgradeProps;
      renderUpsell?: undefined;
    }
  | {
      // Show a bespoke card instead (the Health pages have their own).
      renderUpsell: () => ReactElement;
      upsell?: undefined;
    };

export type ComponentProps = {
  // From getAdminDashboardPlugins(), read inside the shell's render.
  plugin: EnterprisePluginComponent | undefined;
  /*
   * Overrides the edition check, for a screen with its own rule (the license
   * server pages exist on OneUptime Cloud only). Leave it unset otherwise.
   */
  isEligible?: boolean | undefined;
  // Shown while a lazy plugin downloads. Defaults to the in-card loader.
  loadingElement?: ReactElement | undefined;
} & UpsellProps;

/*
 * Whether the page draws the plugin rather than its upsell: the edition
 * allows it (or isEligible says so) and the build ships it. A page that
 * says the upsell somewhere else asks this (the Health landing page, which
 * says it in a quiet line at its end, #12795).
 */
export const isEnterprisePluginShown: (data: {
  plugin: EnterprisePluginComponent | undefined;
  isEligible?: boolean | undefined;
}) => boolean = (data: {
  plugin: EnterprisePluginComponent | undefined;
  isEligible?: boolean | undefined;
}): boolean => {
  const isEligible: boolean =
    data.isEligible === undefined ? IS_ENTERPRISE_EDITION : data.isEligible;

  return isEligible && Boolean(data.plugin);
};

const EnterprisePluginPage: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const Plugin: EnterprisePluginComponent | undefined = props.plugin;

  if (
    !Plugin ||
    !isEnterprisePluginShown({ plugin: Plugin, isEligible: props.isEligible })
  ) {
    if (props.renderUpsell) {
      return props.renderUpsell();
    }

    return (
      <EnterpriseFeatureUpgrade
        {...(props.upsell as EnterpriseFeatureUpgradeProps)}
      />
    );
  }

  return (
    <Suspense fallback={props.loadingElement || <PageSkeleton />}>
      <Plugin />
    </Suspense>
  );
};

export default EnterprisePluginPage;
