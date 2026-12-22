import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Route from "Common/Types/API/Route";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import Navigation from "Common/UI/Utils/Navigation";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  incidentId: ObjectID;
  hasPostmortemNote: boolean;
  postmortemStatusName?: string | undefined;
  postmortemStatusColor?: Color | undefined;
  isDraftWaitingForCallTranscript?: boolean | undefined;
}

/*
 * Shown on a resolved incident's overview so the handoff from response to
 * learning is one click away instead of buried in the left sidebar.
 */
const IncidentPostmortemPromptCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const postmortemRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.INCIDENT_VIEW_POSTMORTEM] as Route,
    { modelId: props.incidentId },
  );

  const title: string = props.hasPostmortemNote
    ? translator.translateText("Postmortem") || "Postmortem"
    : translator.translateText("Write a postmortem") || "Write a postmortem";

  const description: string = props.hasPostmortemNote
    ? translator.translateText(
        "Review the postmortem, action items, or status page publication.",
      ) || "Review the postmortem, action items, or status page publication."
    : props.isDraftWaitingForCallTranscript
      ? translator.translateText(
          "This incident is resolved. An automatic postmortem draft is waiting for the call transcript, or you can open the postmortem now.",
        ) ||
        "This incident is resolved. An automatic postmortem draft is waiting for the call transcript, or you can open the postmortem now."
      : translator.translateText(
          "This incident is resolved. Capture what happened, root cause, and follow-up action items while details are fresh.",
        ) ||
        "This incident is resolved. Capture what happened, root cause, and follow-up action items while details are fresh.";

  const buttonTitle: string = props.hasPostmortemNote
    ? "Open Postmortem"
    : "Write Postmortem";

  return (
    <div
      className="mb-5 flex flex-col gap-3 rounded-xl border border-indigo-200 bg-indigo-50/50 px-5 py-4 sm:flex-row sm:items-center sm:justify-between"
      data-testid="incident-postmortem-prompt"
    >
      <div className="flex min-w-0 items-start gap-3">
        <div
          className="mt-0.5 flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-indigo-100 text-indigo-700"
          aria-hidden="true"
        >
          <Icon icon={IconProp.Book} className="h-5 w-5" />
        </div>
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-2">
            <h3 className="text-sm font-semibold text-gray-900">{title}</h3>
            {props.hasPostmortemNote && props.postmortemStatusName ? (
              <Pill
                text={props.postmortemStatusName}
                isUserContent={true}
                color={props.postmortemStatusColor}
                dataTestId="incident-postmortem-prompt-status"
              />
            ) : null}
          </div>
          <p className="mt-0.5 text-sm text-gray-600">{description}</p>
        </div>
      </div>
      <div className="shrink-0 self-end sm:self-auto">
        <Button
          title={buttonTitle}
          icon={IconProp.ArrowRight}
          buttonStyle={ButtonStyleType.NORMAL}
          buttonSize={ButtonSize.Small}
          dataTestId="incident-postmortem-prompt-action"
          onClick={() => {
            Navigation.navigate(postmortemRoute);
          }}
        />
      </div>
    </div>
  );
};

export default IncidentPostmortemPromptCard;
