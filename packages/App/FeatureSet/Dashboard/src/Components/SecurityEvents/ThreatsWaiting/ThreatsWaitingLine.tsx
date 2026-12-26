import {
  ThreatsWaiting,
  describeThreatsWaiting,
  readThreatsWaiting,
} from "./ThreatsWaitingModel";
import { JSONObject } from "Common/Types/JSON";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export const THREATS_WAITING_TEST_ID: string = "security-threats-waiting";

export interface ComponentProps {
  // Your logs' lastScanResult, or a connection's lastPollResult.
  result: JSONObject | undefined;
  // In a table's cell: how many and since when, and the rest under the pointer.
  isInTable?: boolean | undefined;
  className?: string | undefined;
}

/*
 * That threats wait to open their cases, how many and since when: in amber,
 * as what else asks for attention on the page of their source. Nothing at
 * all while none waits.
 */
const ThreatsWaitingLine: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const waiting: ThreatsWaiting | null = readThreatsWaiting(props.result);

  if (!waiting) {
    return <></>;
  }

  const sentences: Array<string> = describeThreatsWaiting({
    waiting,
    translator,
  });

  if (props.isInTable) {
    return (
      <Tooltip text={sentences.join(" ")} isTextTranslated={true}>
        <p
          className="mt-1 max-w-[16rem] whitespace-normal text-xs leading-5 text-amber-700"
          data-testid={THREATS_WAITING_TEST_ID}
        >
          {sentences[0]}
        </p>
      </Tooltip>
    );
  }

  return (
    <p
      className={`rounded-lg bg-amber-50 px-4 py-3 text-sm text-amber-800 ${props.className || ""}`}
      data-testid={THREATS_WAITING_TEST_ID}
    >
      {sentences.join(" ")}
    </p>
  );
};

export default ThreatsWaitingLine;
