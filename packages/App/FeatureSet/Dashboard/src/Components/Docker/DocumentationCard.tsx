import React, { FunctionComponent, ReactElement } from "react";
import IconProp from "Common/Types/Icon/IconProp";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import { AppVersion } from "Common/UI/Config";
import SetupGuideCard, {
  SetupGuideFrameProps,
  SetupGuideRenderContext,
} from "../SetupGuide/SetupGuideCard";
import { SetupGuideContent } from "../SetupGuide/SetupGuide";
import {
  DOCKER_INSTALL_METHODS,
  getDockerSetupGuide,
  resolveDockerInstallMethod,
} from "../../Pages/Docker/Utils/DocumentationMarkdown";
import { DOCKER_DOCUMENTATION_TRANSLATIONS } from "../../Pages/Docker/Utils/DocumentationTranslations";

export interface ComponentProps extends SetupGuideFrameProps {
  title: string;
  description: string;
  /*
   * The host being set up (its Documentation tab): its identifier, which is
   * the DOCKER_HOST_NAME its agent reports. Omitted on the product pages,
   * where the guide suggests a name for a new host instead.
   */
  hostName?: string | undefined;
}

const DockerDocumentationCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <SetupGuideCard
      title={props.title}
      description={props.description}
      icon={IconProp.Docker}
      newKeyName={translationKey("Docker key")}
      optionsLabel="How do you want to run the agent?"
      options={DOCKER_INSTALL_METHODS}
      keyStepDescription={translationKey(
        "The agent sends this host's metrics and logs to OneUptime with this key. Pick an existing key or create a new one — the commands below update to use it.",
      )}
      getContent={(context: SetupGuideRenderContext): SetupGuideContent => {
        return getDockerSetupGuide({
          oneuptimeUrl: context.oneuptimeUrl,
          apiKey: context.apiKey,
          method: resolveDockerInstallMethod(context.option),
          hostName: props.hostName,
          // The AI agent runs the release this OneUptime runs (#13276).
          serverVersion: AppVersion,
        });
      }}
      translations={DOCKER_DOCUMENTATION_TRANSLATIONS}
      isBare={props.isBare}
      inputs={props.inputs}
      lastStep={props.lastStep}
    />
  );
};

export default DockerDocumentationCard;
