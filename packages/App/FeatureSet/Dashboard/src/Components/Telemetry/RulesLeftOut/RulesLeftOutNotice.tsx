import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import {
  readRulesLeftOutAnswer,
  RULES_LEFT_OUT_API_PATH,
} from "Common/Types/Telemetry/RulesLeftOut";
import { PluralTemplate } from "Common/Types/Translator";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { useLocation } from "react-router-dom";

/*
 * RULES THAT ARE ON AND LEFT OUT, SAID ABOVE THEIR LIST.
 *
 * A project with more rules on than OneUptime reads has its newest left out,
 * and could not tell why they do nothing (Common/Types/Telemetry/
 * RulesLeftOut). A reader who may not see a list is told nothing of it, and
 * neither is anybody whose count could not be read. It is read again on
 * every page of the list, and every half minute while something is left out,
 * so that the notice goes once enough of them are off.
 */

export interface RuleList {
  table: string;
  // The list's name, as its menu entry says it.
  title: string;
  // Scrub rules: telemetry is not accepted while some of them are not read.
  holdsTelemetryBack?: boolean | undefined;
}

export const LEFT_OUT: PluralTemplate = {
  one: "{{count}} of these is on but not used. This project has more of them on than OneUptime can use, so the newest are left out. Turn off or delete the ones you no longer need.",
  other:
    "{{count}} of these are on but not used. This project has more of them on than OneUptime can use, so the newest are left out. Turn off or delete the ones you no longer need.",
};

export const HELD_BACK: PluralTemplate = {
  one: "{{count}} of these is on but cannot be read, because this project has more of them on than OneUptime can read. Until you turn off or delete some, OneUptime does not accept the telemetry they are for, so that none is stored unscrubbed.",
  other:
    "{{count}} of these are on but cannot be read, because this project has more of them on than OneUptime can read. Until you turn off or delete some, OneUptime does not accept the telemetry they are for, so that none is stored unscrubbed.",
};

const READ_AGAIN_MS: number = 30 * 1000;

async function readLeftOut(table: string): Promise<number> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromString(APP_API_URL.toString()).addRoute(
        RULES_LEFT_OUT_API_PATH,
      ),
      data: { table },
      headers: { ...ModelAPI.getCommonHeaders() },
    });

  return response instanceof HTTPErrorResponse
    ? 0
    : readRulesLeftOutAnswer(response.data);
}

const RulesLeftOutNotice: FunctionComponent<{
  lists: ReadonlyArray<RuleList>;
  className?: string | undefined;
}> = (props: {
  lists: ReadonlyArray<RuleList>;
  className?: string | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const { pathname } = useLocation();
  const [leftOut, setLeftOut] = useState<Record<string, number>>({});
  const isAnyLeftOut: boolean = Object.values(leftOut).some(
    (count: number): boolean => {
      return count > 0;
    },
  );

  useEffect(() => {
    let isCurrent: boolean = true;

    const readList: (list: RuleList) => Promise<void> = async (
      list: RuleList,
    ): Promise<void> => {
      const count: number = await readLeftOut(list.table).catch((): number => {
        return 0;
      });

      if (isCurrent) {
        setLeftOut((counts: Record<string, number>) => {
          return counts[list.table] === count
            ? counts
            : { ...counts, [list.table]: count };
        });
      }
    };
    const read: () => void = (): void => {
      for (const list of props.lists) {
        void readList(list);
      }
    };

    read();
    const timer: ReturnType<typeof setInterval> | undefined = isAnyLeftOut
      ? setInterval(read, READ_AGAIN_MS)
      : undefined;

    return () => {
      isCurrent = false;
      clearInterval(timer);
    };
  }, [props.lists, pathname, isAnyLeftOut]);

  return (
    <>
      {props.lists
        .filter((list: RuleList): boolean => {
          return (leftOut[list.table] || 0) > 0;
        })
        .map((list: RuleList): ReactElement => {
          return (
            <Alert
              key={list.table}
              type={AlertType.WARNING}
              className={props.className}
              strongTitle={list.title}
              title={translator.translatePlural(
                list.holdsTelemetryBack ? HELD_BACK : LEFT_OUT,
                leftOut[list.table] || 0,
              )}
              dataTestId={`rules-left-out-${list.table}`}
            />
          );
        })}
    </>
  );
};

export default RulesLeftOutNotice;
