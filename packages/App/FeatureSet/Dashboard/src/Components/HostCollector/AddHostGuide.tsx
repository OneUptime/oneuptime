import React, {
  FunctionComponent,
  ReactElement,
  useMemo,
  useState,
} from "react";
import IconProp from "Common/Types/Icon/IconProp";
import Host from "Common/Models/DatabaseModels/Host";
import ObjectID from "Common/Types/ObjectID";
import Route from "Common/Types/API/Route";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import { AppVersion } from "Common/UI/Config";
import useTranslator from "Common/UI/Utils/UseTranslator";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import SetupGuideCard, {
  SetupGuideRenderContext,
} from "../SetupGuide/SetupGuideCard";
import { SetupGuideContent } from "../SetupGuide/SetupGuide";
import AppLink from "../AppLink/AppLink";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import { HostCollectorOsType } from "Common/Types/HostCollector/HostCollector";
import {
  HostAddOption,
  getHostAddGuide,
  getHostAddOptionForOsType,
  getHostAddOptionOsType,
  getHostAddOptions,
  resolveHostAddOption,
} from "./HostCollectorGuide";
import HostConnectionWatch from "./HostConnectionWatch";

/*
 * Adding a host, OneUptime's default way: pick what the host runs and a
 * key, run one command on the host, and watch it connect. The Hosts list
 * shows it in its Add Host dialog (an empty list's showcase opens that
 * too); a host that was set up by hand shows it on its Collector page, to
 * hand its collector over to OneUptime.
 *
 * The same shape every "add it, then it just reports" flow takes: a few ways
 * in at the top, the key, the one thing to run, then a live last step that
 * says when it worked.
 */

/*
 * Under the step that waits, while adding hosts. On a host's own page - its
 * collector handed over or installed again - the step's live line says it
 * all ("Waiting for the new collector to connect").
 */
export const ADD_HOST_WAIT_STEP_DESCRIPTION: string = translationKey(
  "It shows up under Hosts as soon as it connects, with the config OneUptime sent it.",
);

export const ADD_HOST_ANDROID_WAIT_STEP_DESCRIPTION: string = translationKey(
  "It shows up under Hosts and Inventory as soon as the Android agent reports.",
);

export const ADD_HOST_AI_AGENT_TOGGLE_TITLE: string = translationKey(
  "Include Host AI agent (read-only)",
);

export const ADD_HOST_AI_AGENT_TOGGLE_DESCRIPTION: string = translationKey(
  "Also show a step to install the Host AI agent so OneUptime AI can investigate incidents on this Linux host.",
);

export interface ComponentProps {
  title?: string | undefined;
  description?: string | undefined;
  initialOption?: HostAddOption | undefined;
  /*
   * The host's own system, when OneUptime knows it (a host's own page):
   * the guide gives only that system's command, without asking.
   */
  osType?: HostCollectorOsType | null | undefined;
  // The host's collector registered: it is in the project from now on.
  onHostConnected?: ((host: Host) => void) | undefined;
  // Its first data arrived: it reports (the last step turns green).
  onHostReporting?: ((host: Host) => void) | undefined;
  /*
   * The host already reports through a collector installed by hand: the
   * command stops that one (its Collector page hands it over to OneUptime).
   */
  replaceExisting?: boolean | undefined;
  /*
   * No "Install the collector yourself" topic: the page shows the manual
   * guide below, or the collector is OneUptime's already.
   */
  hideManualInstallTopic?: boolean | undefined;
  // The last step waits for this host only (a host's own page).
  hostId?: ObjectID | undefined;
  // That host's identifier: the command names it, and reports into it.
  hostIdentifier?: string | undefined;
  // Without its card and header, in a dialog that has its own (Add Host).
  isBare?: boolean | undefined;
}

/*
 * Under the four systems, while adding hosts: a cluster's nodes are not
 * added here, the Kubernetes agent monitors them - and where to set it up.
 * When Android is picked, also offer a direct link to Managed Devices so
 * Esper / Intune / Workspace ONE / SOTI fleets can be imported too.
 */
const KubernetesNodesNote: FunctionComponent<{
  isAndroid?: boolean | undefined;
}> = (props: { isAndroid?: boolean | undefined }): ReactElement => {
  const translator: Translator = useTranslator();

  if (props.isAndroid) {
    return (
      <span data-testid="add-host-android-mdm-note">
        {translator.translateText(
          "Managing a fleet with Esper, Intune, Workspace ONE or SOTI?",
        )}{" "}
        <AppLink
          to={RouteUtil.populateRouteParams(
            RouteMap[PageMap.INVENTORY_MANAGED_DEVICES] as Route,
          )}
          className="font-medium text-indigo-600 hover:text-indigo-800 hover:underline"
        >
          {translator.translateTemplate("Connect your device manager")}
        </AppLink>
      </span>
    );
  }

  return (
    <span data-testid="add-host-kubernetes-note">
      {translator.translateText(
        "Kubernetes nodes are monitored by the Kubernetes agent instead.",
      )}{" "}
      <AppLink
        to={RouteUtil.populateRouteParams(
          RouteMap[PageMap.KUBERNETES_DOCUMENTATION] as Route,
        )}
        className="font-medium text-indigo-600 hover:text-indigo-800 hover:underline"
      >
        {translator.translateTemplate("Set up the Kubernetes agent")}
      </AppLink>
    </span>
  );
};

const AddHostGuide: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  // Hosts that report from now on are the ones this guide added.
  const since: Date = useMemo(() => {
    return new Date();
  }, []);
  const initialOption: HostAddOption = props.osType
    ? getHostAddOptionForOsType(props.osType)
    : resolveHostAddOption(props.initialOption);
  const [selectedOption, setSelectedOption] =
    useState<HostAddOption>(initialOption);
  const [includeAiAgent, setIncludeAiAgent] = useState<boolean>(false);
  const showAiAgentToggle: boolean =
    !props.hostId && !props.replaceExisting && selectedOption === "linux";

  return (
    <SetupGuideCard
      title={props.title || "Add a host"}
      description={
        props.description ||
        "Run one command on the host. It installs the OpenTelemetry Collector, and OneUptime keeps its config up to date: no config.yaml to write."
      }
      icon={IconProp.Server}
      isBare={props.isBare}
      newKeyName={translationKey("Hosts key")}
      optionsLabel="What does the host run?"
      options={getHostAddOptions(props.osType, {
        includeAndroid: !props.hostId && !props.replaceExisting,
      })}
      optionsNote={
        props.hostId ? undefined : (
          <KubernetesNodesNote isAndroid={selectedOption === "android"} />
        )
      }
      initialOption={
        props.osType
          ? getHostAddOptionForOsType(props.osType)
          : props.initialOption
      }
      onOptionChange={(option: string): void => {
        setSelectedOption(resolveHostAddOption(option));
      }}
      inputs={
        showAiAgentToggle ? (
          <div data-testid="add-host-ai-agent-toggle">
            <Toggle
              title={ADD_HOST_AI_AGENT_TOGGLE_TITLE}
              description={ADD_HOST_AI_AGENT_TOGGLE_DESCRIPTION}
              value={includeAiAgent}
              onChange={setIncludeAiAgent}
            />
          </div>
        ) : undefined
      }
      getContent={(context: SetupGuideRenderContext): SetupGuideContent => {
        return getHostAddGuide({
          oneuptimeUrl: context.oneuptimeUrl,
          apiKey: context.apiKey,
          option: resolveHostAddOption(context.option),
          hostIdentifier: props.hostIdentifier,
          replaceExisting: props.replaceExisting,
          hideManualInstallTopic: props.hideManualInstallTopic,
          includeAiAgent: showAiAgentToggle && includeAiAgent,
          serverVersion: AppVersion,
        });
      }}
      lastStep={{
        title: translator.translateTemplate("Wait for the host"),
        description: props.hostId
          ? undefined
          : translator.translateTemplate(
              selectedOption === "android"
                ? ADD_HOST_ANDROID_WAIT_STEP_DESCRIPTION
                : ADD_HOST_WAIT_STEP_DESCRIPTION,
            ),
        content: (
          <HostConnectionWatch
            key={selectedOption === "android" ? "android" : "collector"}
            since={since}
            hostId={props.hostId}
            osType={
              selectedOption === "android"
                ? undefined
                : getHostAddOptionOsType(selectedOption)
            }
            isAndroid={selectedOption === "android"}
            onHostConnected={props.onHostConnected}
            onHostReporting={props.onHostReporting}
          />
        ),
      }}
    />
  );
};

export default AddHostGuide;
