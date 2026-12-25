import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import CapacityPlanCard from "./CapacityPlan";
import CapacityTrend from "./CapacityTrend";
import HealthPage from "./HealthPage";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import InstanceCapacityUtil, {
  INSTANCE_CAPACITY_STATES,
  InstanceCapacityAnswer,
  InstanceCapacityCheck,
  InstanceCapacityResult,
  InstanceCapacityState,
  InstanceCapacityWords,
} from "Common/Types/InstanceCapacity/InstanceCapacity";
import { JSONObject } from "Common/Types/JSON";
import { translationKey } from "Common/Types/Translator";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useEffect,
  useState,
} from "react";

/*
 * ONEUPTIME HEALTH > CAPACITY: WHAT THIS SERVER IS ABOUT TO RUN OUT OF.
 *
 * One line a limit - Valkey memory, the background jobs, PostgreSQL's
 * connections, ClickHouse's disk, the global probes - with how close the
 * server is to it now, where its limit is, and the one setting that gives
 * it more room (Common/Types/InstanceCapacity, read by GET
 * /admin/health/capacity). Every edition, and nothing to set up: the
 * Workers' capacity job emails the master admins when one gets near its
 * limit, and this page reads the same answer, with the same hysteresis, so
 * the two never disagree. ClickHouse's disk's emails have a switch, on the
 * ClickHouse page; its line here shows either way. Each line also draws its
 * last 30 days and says when it runs out (#12799, CapacityTrend), from the
 * samples the job keeps once an hour.
 */

export const INSTANCE_CAPACITY_API_ROUTE: string = "/admin/health/capacity";

export const CAPACITY_COPY: {
  title: string;
  description: string;
  loadFailed: string;
  recheck: string;
  checkedAt: string;
} = {
  title: translationKey("Limits"),
  description: translationKey(
    "How close this server is to each of its limits, and the setting that gives it more room. Master admins get an email when one gets near its limit.",
  ),
  loadFailed: translationKey("The capacity checks could not be read."),
  recheck: translationKey("Re-check"),
  checkedAt: translationKey("Checked {{time}}"),
};

// A state's chip: what it says about how the limit is doing.
const STATE_TONES: Record<InstanceCapacityState, PillTone> = {
  [InstanceCapacityState.Healthy]: PillTone.Success,
  [InstanceCapacityState.NearLimit]: PillTone.Warning,
  [InstanceCapacityState.Unknown]: PillTone.Neutral,
};

export type CapacityState =
  | { kind: "loading" }
  | { kind: "answer"; answer: InstanceCapacityAnswer }
  | { kind: "failed"; message: string };

export const readCapacity: () => Promise<CapacityState> =
  async (): Promise<CapacityState> => {
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            INSTANCE_CAPACITY_API_ROUTE,
          ),
        });

      if (response instanceof HTTPErrorResponse) {
        return { kind: "failed", message: API.getFriendlyMessage(response) };
      }

      const answer: InstanceCapacityAnswer | null =
        InstanceCapacityUtil.parseAnswer(response.data);

      return answer && answer.results.length > 0
        ? { kind: "answer", answer: answer }
        : { kind: "failed", message: CAPACITY_COPY.loadFailed };
    } catch (err) {
      return { kind: "failed", message: API.getFriendlyMessage(err) };
    }
  };

// A sample's value in its check's unit, for a limit drawn as values.
const formatCapacityValue: (
  check: InstanceCapacityCheck,
  value: number,
  translator: Translator,
) => string = (
  check: InstanceCapacityCheck,
  value: number,
  translator: Translator,
): string => {
  switch (check) {
    case InstanceCapacityCheck.ValkeyMemory:
    case InstanceCapacityCheck.PostgresDisk:
    case InstanceCapacityCheck.ClickhouseDisk:
      return InstanceCapacityUtil.formatBytes(value, translator);
    case InstanceCapacityCheck.QueueBacklog:
      return InstanceCapacityUtil.formatDuration(value, translator);
    default:
      return translator.formatNumber(value);
  }
};

// A setting's name as it is typed: in a values file or a config.env.
const Setting: FunctionComponent<{ text: string }> = (props: {
  text: string;
}): ReactElement => {
  return (
    <code className="rounded bg-gray-100 px-1 py-0.5 font-mono text-xs text-gray-800">
      {props.text}
    </code>
  );
};

export const CapacityRow: FunctionComponent<{
  result: InstanceCapacityResult;
}> = (props: { result: InstanceCapacityResult }): ReactElement => {
  const translator: Translator = useTranslator();
  const words: InstanceCapacityWords = InstanceCapacityUtil.getWords(
    props.result,
    translator,
  );
  const slots: Record<string, ReactNode> = {};

  for (const [slot, setting] of Object.entries(words.setting.slots)) {
    slots[slot] = <Setting text={setting} />;
  }

  /*
   * The name and its state on one line, then what was measured, where its
   * limit is, and the setting that gives it more room. A word too long for
   * the line - a probe's name, a setting's - breaks rather than run out of
   * the card on a phone.
   */
  return (
    <li
      className="space-y-1 break-words px-4 py-4 text-sm"
      data-testid={`capacity-${props.result.check}`}
      data-state={props.result.state}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="font-semibold text-gray-900" data-testid="capacity-title">
          {translator.translateText(words.title) || words.title}
        </p>
        {/*
         * The state's English name, which the pill looks up once in the
         * reader's language (#8067): words.state is the same name, but it
         * comes from words the translator was handed.
         */}
        <Pill
          text={INSTANCE_CAPACITY_STATES[props.result.state]}
          tone={STATE_TONES[props.result.state]}
          size={PillSize.Small}
          isDotHidden={true}
          dataTestId="capacity-state"
        />
      </div>
      <p className="text-gray-700" data-testid="capacity-measure">
        {words.measure}
      </p>
      {/* Its last 30 days, and when it runs out (#12799). */}
      {(props.result.trend && props.result.trend.length > 0) ||
      words.forecast ? (
        <div
          className="flex flex-wrap items-start gap-x-4 gap-y-1 pt-1"
          data-testid="capacity-outlook"
        >
          {props.result.trend && props.result.trend.length > 0 ? (
            <CapacityTrend
              points={props.result.trend}
              formatValue={(value: number): string => {
                return formatCapacityValue(
                  props.result.check,
                  value,
                  translator,
                );
              }}
              formatPercent={(percent: number): string => {
                return InstanceCapacityUtil.formatPercent(percent, translator);
              }}
            />
          ) : (
            <></>
          )}
          {words.forecast ? (
            <p
              className="min-w-0 flex-1 text-gray-700"
              data-testid="capacity-forecast"
            >
              {words.forecast}
            </p>
          ) : (
            <></>
          )}
        </div>
      ) : (
        <></>
      )}
      {words.limits.map((limit: string): ReactElement => {
        return (
          <p
            key={limit}
            className="text-xs text-gray-500"
            data-testid="capacity-limit"
          >
            {limit}
          </p>
        );
      })}
      <div
        className="flex items-start gap-2 pt-1 text-gray-600"
        data-testid="capacity-setting"
      >
        <Icon
          icon={IconProp.Wrench}
          size={SizeProp.Small}
          className="mt-0.5 h-4 w-4 flex-shrink-0 text-gray-400"
        />
        <span className="min-w-0">
          <TranslatedSentence
            template={words.setting.template}
            values={words.setting.values}
            slots={slots}
          />
        </span>
      </div>
    </li>
  );
};

export const CapacityChecks: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [state, setState] = useState<CapacityState>({ kind: "loading" });
  const [isRechecking, setIsRechecking] = useState<boolean>(false);
  // Bumped by Re-check or Try again: the card reads the answer again in place.
  const [attempt, setAttempt] = useState<number>(0);

  useEffect(() => {
    let isCurrent: boolean = true;

    readCapacity()
      .then((next: CapacityState): void => {
        if (isCurrent) {
          setState(next);
          setIsRechecking(false);
        }
      })
      .catch((err: unknown): void => {
        if (isCurrent) {
          setState({ kind: "failed", message: API.getFriendlyMessage(err) });
          setIsRechecking(false);
        }
      });

    return (): void => {
      isCurrent = false;
    };
  }, [attempt]);

  const handleRecheck: () => void = (): void => {
    setIsRechecking(true);
    setAttempt((count: number): number => {
      return count + 1;
    });
  };

  const checkedAtText: string | null =
    state.kind === "answer" &&
    state.answer.checkedAt &&
    !Number.isNaN(Date.parse(state.answer.checkedAt))
      ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
          OneUptimeDate.fromString(state.answer.checkedAt),
        )
      : null;

  return (
    <Card
      title={CAPACITY_COPY.title}
      description={CAPACITY_COPY.description}
      buttons={[
        {
          title: CAPACITY_COPY.recheck,
          icon: IconProp.Refresh,
          buttonStyle: ButtonStyleType.OUTLINE,
          isLoading: isRechecking,
          disabled: state.kind === "loading" || isRechecking,
          onClick: handleRecheck,
        },
      ]}
    >
      <div data-testid="capacity">
        {state.kind === "loading" ? (
          <div data-testid="capacity-skeleton">
            <DetailListSkeleton fields={4} columns={1} />
          </div>
        ) : state.kind === "failed" ? (
          <ErrorMessage
            message={state.message}
            whatFailed={translator.translateTemplate(CAPACITY_COPY.loadFailed)}
            onRefreshClick={handleRecheck}
          />
        ) : (
          <div className="space-y-3">
            <ul className="divide-y divide-gray-100 rounded-md border border-gray-200">
              {state.answer.results
                .filter((result: InstanceCapacityResult): boolean => {
                  /*
                   * PostgreSQL's disk where the install does not tell its
                   * size (#12766): nothing to measure, and its disk is
                   * ClickHouse's on a stock Docker Compose install. Nor is
                   * there a Valkey to measure on a server without one.
                   */
                  return !(
                    (result.check === InstanceCapacityCheck.PostgresDisk ||
                      result.check === InstanceCapacityCheck.ValkeyMemory) &&
                    result.isNotApplicable
                  );
                })
                .map((result: InstanceCapacityResult): ReactElement => {
                  return <CapacityRow key={result.check} result={result} />;
                })}
            </ul>
            {checkedAtText ? (
              <p
                className="text-xs text-gray-500"
                data-testid="capacity-checked-at"
              >
                {translator.translateTemplate(CAPACITY_COPY.checkedAt, {
                  time: checkedAtText,
                })}
              </p>
            ) : (
              <></>
            )}
          </div>
        )}
      </div>
    </Card>
  );
};

const HealthCapacity: FunctionComponent = (): ReactElement => {
  return (
    <HealthPage
      title="Capacity"
      currentRoute={RouteMap[PageMap.HEALTH_CAPACITY] as Route}
    >
      <CapacityChecks />
      {/* Which scale profile fits, and the change to it (#12915). */}
      <CapacityPlanCard />
    </HealthPage>
  );
};

export default HealthCapacity;
