import React, { FunctionComponent, ReactElement } from "react";
import IconProp from "Common/Types/Icon/IconProp";
import SetupGuideCard, {
  SetupGuideFrameProps,
  SetupGuideRenderContext,
} from "../SetupGuide/SetupGuideCard";
import { SetupGuideContent } from "../SetupGuide/SetupGuide";
import {
  PROXMOX_CONNECT_METHODS,
  getProxmoxSetupGuide,
  resolveProxmoxConnectMethod,
} from "../../Pages/Proxmox/Utils/DocumentationMarkdown";
import { PROXMOX_DOCUMENTATION_TRANSLATIONS } from "../../Pages/Proxmox/Utils/DocumentationTranslations";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import { AppVersion } from "Common/UI/Config";

export interface ComponentProps extends SetupGuideFrameProps {
  title: string;
  description: string;
  /*
   * The cluster being set up (its Documentation tab). Omitted on the product
   * pages, where the guide suggests a name for a new cluster instead.
   */
  clusterName?: string | undefined;
}

const ProxmoxDocumentationCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <SetupGuideCard
      title={props.title}
      description={props.description}
      icon={IconProp.Proxmox}
      newKeyName={translationKey("Proxmox key")}
      optionsLabel="How do you want to connect your cluster?"
      options={PROXMOX_CONNECT_METHODS}
      keyStepDescription={translationKey(
        "The agent sends your cluster's metrics to OneUptime with this key. Pick an existing key or create a new one — the commands below update to use it.",
      )}
      getContent={(context: SetupGuideRenderContext): SetupGuideContent => {
        return getProxmoxSetupGuide({
          oneuptimeUrl: context.oneuptimeUrl,
          apiKey: context.apiKey,
          hasApiKey: context.hasApiKey,
          method: resolveProxmoxConnectMethod(context.option),
          clusterName: props.clusterName,
          serverVersion: AppVersion,
        });
      }}
      translations={PROXMOX_DOCUMENTATION_TRANSLATIONS}
      isBare={props.isBare}
      inputs={props.inputs}
      lastStep={props.lastStep}
    />
  );
};

export default ProxmoxDocumentationCard;
