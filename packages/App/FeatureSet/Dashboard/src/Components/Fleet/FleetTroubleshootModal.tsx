import AgentUpgradeModal from "../AgentVersion/AgentUpgradeModal";
import AppLink from "../AppLink/AppLink";
import ProbeVersionElement from "../Probe/ProbeVersion";
import {
  FLEET_CONSOLE_COPY,
  FLEET_STATUS_LABELS,
  FLEET_STATUS_TONES,
  FLEET_TROUBLESHOOT_STEPS,
  FleetItem,
  canFleetItemUpgrade,
} from "./FleetTypes";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { LABEL_WITH_COLON } from "Common/UI/Utils/LabelWithColon";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useState } from "react";

/*
 * 1-click Upgrade / Troubleshoot modal for any Fleet Console row (#11670).
 *
 * When opened on an outdated agent that has an AgentKind + latestVersion and
 * the caller asks for upgrade instructions, delegates directly to the shared
 * AgentUpgradeModal (the exact commands from each agent's setup guide). For
 * disconnected / failing / healthy rows (or connectors / probes), renders a
 * concise diagnostic summary and targeted checklist with deep links to the
 * resource and its setup guide.
 */

export interface ComponentProps {
  item: FleetItem;
  initialMode?: "upgrade" | "troubleshoot" | undefined;
  onClose: () => void;
}

const FleetTroubleshootModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const canUpgradeAgent: boolean = Boolean(
    props.item.isOutdated &&
      props.item.agentKind &&
      props.item.version &&
      props.item.latestVersion,
  );
  const canUpgradeProbe: boolean = Boolean(
    props.item.isOutdated && props.item.probeRecord,
  );
  const canUpgrade: boolean = canFleetItemUpgrade(props.item);
  const [mode, setMode] = useState<"upgrade" | "troubleshoot">(
    props.initialMode === "upgrade" && canUpgrade ? "upgrade" : "troubleshoot",
  );

  if (
    mode === "upgrade" &&
    canUpgradeAgent &&
    props.item.agentKind &&
    props.item.version &&
    props.item.latestVersion
  ) {
    return (
      <AgentUpgradeModal
        kind={props.item.agentKind}
        currentVersion={props.item.version}
        latestVersion={props.item.latestVersion}
        setupGuideRoute={props.item.setupGuideRoute}
        onClose={props.onClose}
      />
    );
  }

  const translate: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  const isProbeUpgradeView: boolean = mode === "upgrade" && canUpgradeProbe;

  const title: string = translator.translateTemplate(
    isProbeUpgradeView
      ? FLEET_CONSOLE_COPY.probeUpgradeTitle
      : FLEET_CONSOLE_COPY.troubleshootModalTitle,
    { name: props.item.name },
  );
  const steps: ReadonlyArray<string> =
    FLEET_TROUBLESHOOT_STEPS[props.item.troubleshootKind];

  return (
    <Modal
      title={title}
      isTitleTranslated={true}
      description={translate(props.item.typeLabel)}
      onClose={props.onClose}
      closeButtonText="Close"
      modalWidth={ModalWidth.Medium}
    >
      <div className="space-y-5" data-testid="fleet-troubleshoot-dialog">
        {/* Mode switcher when both Troubleshoot and Upgrade apply */}
        {canUpgrade ? (
          <div
            role="tablist"
            className="inline-flex rounded-lg border border-gray-200 bg-gray-50 p-0.5"
            data-testid="fleet-modal-mode-tabs"
          >
            <button
              type="button"
              role="tab"
              aria-selected={mode === "troubleshoot"}
              data-testid="fleet-modal-tab-troubleshoot"
              onClick={() => {
                setMode("troubleshoot");
              }}
              className={`rounded-md px-3 py-1 text-xs font-medium transition-colors ${
                mode === "troubleshoot"
                  ? "bg-white text-gray-900 shadow-sm"
                  : "text-gray-600 hover:text-gray-900"
              }`}
            >
              {translate(FLEET_CONSOLE_COPY.tabTroubleshoot)}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={mode === "upgrade"}
              data-testid="fleet-modal-tab-upgrade"
              onClick={() => {
                setMode("upgrade");
              }}
              className={`rounded-md px-3 py-1 text-xs font-medium transition-colors ${
                mode === "upgrade"
                  ? "bg-white text-gray-900 shadow-sm"
                  : "text-gray-600 hover:text-gray-900"
              }`}
            >
              {translate(FLEET_CONSOLE_COPY.tabUpgrade)}
            </button>
          </div>
        ) : (
          <></>
        )}

        {/* Status & Heartbeat summary */}
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-gray-200 bg-gray-50 px-4 py-3">
          <div className="flex items-center gap-2.5">
            <Pill
              text={FLEET_STATUS_LABELS[props.item.status]}
              tone={FLEET_STATUS_TONES[props.item.status]}
              size={PillSize.Small}
            />
            <span className="text-xs font-medium text-gray-600">
              {translate(props.item.typeLabel)}
            </span>
          </div>
          {props.item.lastSeenAt ? (
            <span className="text-xs text-gray-600">
              {translator.translateTemplate(LABEL_WITH_COLON, {
                label: translate(FLEET_CONSOLE_COPY.troubleshootLastSeen),
              })}{" "}
              {OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                props.item.lastSeenAt,
              )}
            </span>
          ) : (
            <></>
          )}
        </div>

        {/* Last reported error if present (always visible even on probe upgrade tab) */}
        {props.item.statusDetail ? (
          <div
            data-testid="fleet-troubleshoot-error"
            className="rounded-lg border border-red-200 bg-red-50 px-4 py-3"
          >
            <p className="text-xs font-semibold text-red-800">
              {translate(FLEET_CONSOLE_COPY.troubleshootErrorLabel)}
            </p>
            <p className="mt-1 break-words font-mono text-xs text-red-700">
              {props.item.statusDetail}
            </p>
          </div>
        ) : (
          <></>
        )}

        {isProbeUpgradeView && props.item.probeRecord ? (
          <div className="space-y-4" data-testid="fleet-probe-upgrade-panel">
            <p className="text-sm text-gray-700">
              {translate(FLEET_CONSOLE_COPY.probeUpgradeIntro)}
            </p>
            <div className="rounded-lg border border-amber-200 bg-amber-50/60 px-4 py-3">
              <ProbeVersionElement
                probe={props.item.probeRecord}
                variant="detail"
              />
            </div>
            <div>
              <h4 className="text-sm font-semibold text-gray-900">
                {translate(FLEET_CONSOLE_COPY.probeUpgradeStepsTitle)}
              </h4>
              <ol className="mt-2.5 list-decimal space-y-2 pl-5 text-sm text-gray-700">
                {FLEET_CONSOLE_COPY.probeUpgradeSteps.map(
                  (step: string, index: number): ReactElement => {
                    return <li key={index}>{translate(step)}</li>;
                  },
                )}
              </ol>
            </div>
          </div>
        ) : (
          /* Troubleshooting checklist */
          <div>
            <h4 className="text-sm font-semibold text-gray-900">
              {translate(FLEET_CONSOLE_COPY.troubleshootStepsTitle)}
            </h4>
            <ol className="mt-2.5 list-decimal space-y-2 pl-5 text-sm text-gray-700">
              {steps.map((step: string, index: number): ReactElement => {
                return <li key={index}>{translate(step)}</li>;
              })}
            </ol>
          </div>
        )}

        {/* Actions */}
        <div className="flex flex-wrap items-center gap-3 border-t border-gray-100 pt-4">
          {canUpgrade && !isProbeUpgradeView ? (
            <Button
              title={FLEET_CONSOLE_COPY.troubleshootUpgradeInstead}
              buttonStyle={ButtonStyleType.PRIMARY}
              buttonSize={ButtonSize.Small}
              icon={IconProp.ArrowCircleUp}
              dataTestId="fleet-troubleshoot-open-upgrade"
              onClick={() => {
                setMode("upgrade");
              }}
            />
          ) : (
            <></>
          )}
          <AppLink
            to={props.item.resourceRoute}
            onNavigateComplete={props.onClose}
            dataTestId="fleet-troubleshoot-open-resource"
            className="inline-flex items-center gap-1.5 text-sm font-medium text-indigo-600 hover:text-indigo-800 hover:underline"
          >
            <span>
              {translate(FLEET_CONSOLE_COPY.troubleshootOpenResource)}
            </span>
            <Icon icon={IconProp.ChevronRight} className="h-4 w-4" />
          </AppLink>
          {props.item.setupGuideRoute ? (
            <AppLink
              to={props.item.setupGuideRoute}
              onNavigateComplete={props.onClose}
              dataTestId="fleet-troubleshoot-open-guide"
              className="inline-flex items-center gap-1.5 text-sm font-medium text-indigo-600 hover:text-indigo-800 hover:underline"
            >
              <Icon icon={IconProp.BookOpen} className="h-4 w-4" />
              <span>{translate(FLEET_CONSOLE_COPY.troubleshootOpenGuide)}</span>
            </AppLink>
          ) : (
            <></>
          )}
        </div>
      </div>
    </Modal>
  );
};

export default FleetTroubleshootModal;
