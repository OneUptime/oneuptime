import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import CapacityPlanUtil, {
  CapacityPlan,
  CapacityPlanFit,
  CapacityPlanWords,
} from "Common/Types/Capacity/CapacityPlan";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import { translationKey } from "Common/Types/Translator";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import CodeBlock from "Common/UI/Components/CodeBlock/CodeBlock";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * ONEUPTIME HEALTH > CAPACITY > PLAN: WHETHER THE SCALE PROFILE THAT RUNS
 * STILL FITS WHAT THIS SERVER MEASURED, AND THE CHANGE TO MAKE (#12915).
 *
 * Limits say which limit is close now; the plan says whether to move up: when
 * one is short, or telemetry is refused. The telemetry of the last 30 days
 * and what ClickHouse's disk settles at stand beside it. Then the change,
 * ready to copy: a helm upgrade, or config.env lines and npm start; on the
 * standalone quickstart, which runs one size, the install that gives more
 * (#13405). And what it measured, over which days. Every edition. The server
 * works it out, for GET /admin/health/capacity/plan, and
 * Common/Types/Capacity/CapacityPlan words it.
 */

export const CAPACITY_PLAN_API_ROUTE: string = "/admin/health/capacity/plan";

export const CAPACITY_PLAN_COPY: {
  title: string;
  description: string;
  loadFailed: string;
  recheck: string;
  fitsTitle: string;
  measuredTitle: string;
  checkedAt: string;
} = {
  title: translationKey("Capacity plan"),
  description: translationKey(
    "Which scale profile fits what this server measured over the last 30 days, and the change that gets it there.",
  ),
  loadFailed: translationKey("The capacity plan could not be read."),
  recheck: translationKey("Re-check"),
  fitsTitle: translationKey("How each resource fits"),
  measuredTitle: translationKey("What was measured"),
  checkedAt: translationKey("Checked {{time}}"),
};

// A fit's chip: OK, tight, over - too small - or not known.
const FIT_TONES: Record<CapacityPlanFit, PillTone> = {
  [CapacityPlanFit.Ok]: PillTone.Success,
  [CapacityPlanFit.Tight]: PillTone.Warning,
  [CapacityPlanFit.Over]: PillTone.Danger,
  [CapacityPlanFit.Unknown]: PillTone.Neutral,
};

export type CapacityPlanState =
  | { kind: "loading" }
  | { kind: "answer"; plan: CapacityPlan }
  | { kind: "failed"; message: string };

export const readCapacityPlan: () => Promise<CapacityPlanState> =
  async (): Promise<CapacityPlanState> => {
    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.get<JSONObject>({
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            CAPACITY_PLAN_API_ROUTE,
          ),
        });

      if (response instanceof HTTPErrorResponse) {
        return { kind: "failed", message: API.getFriendlyMessage(response) };
      }

      const plan: CapacityPlan | null = CapacityPlanUtil.parse(response.data);

      return plan
        ? { kind: "answer", plan: plan }
        : { kind: "failed", message: CAPACITY_PLAN_COPY.loadFailed };
    } catch (err) {
      return { kind: "failed", message: API.getFriendlyMessage(err) };
    }
  };

// A UTC day (YYYY-MM-DD) as the reader reads a date: "Nov 6, 2026".
const formatDay: (day: string) => string = (day: string): string => {
  return OneUptimeDate.getDateAsFormattedStringInTimezone({
    date: `${day}T00:00:00.000Z`,
    timezone: "UTC",
    onlyShowDate: true,
  });
};

export const CapacityPlanCard: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [state, setState] = useState<CapacityPlanState>({ kind: "loading" });
  const [isRechecking, setIsRechecking] = useState<boolean>(false);
  // Bumped by Re-check or Try again: the card reads the plan again in place.
  const [attempt, setAttempt] = useState<number>(0);

  useEffect(() => {
    let isCurrent: boolean = true;

    readCapacityPlan()
      .then((next: CapacityPlanState): void => {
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

  const words: CapacityPlanWords | null =
    state.kind === "answer"
      ? CapacityPlanUtil.getWords({
          plan: state.plan,
          translator: translator,
          formatDay: formatDay,
        })
      : null;
  const checkedAtText: string | null =
    state.kind === "answer" &&
    state.plan.checkedAt &&
    !Number.isNaN(Date.parse(state.plan.checkedAt))
      ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
          OneUptimeDate.fromString(state.plan.checkedAt),
        )
      : null;

  return (
    <Card
      title={CAPACITY_PLAN_COPY.title}
      description={CAPACITY_PLAN_COPY.description}
      buttons={[
        {
          title: CAPACITY_PLAN_COPY.recheck,
          icon: IconProp.Refresh,
          buttonStyle: ButtonStyleType.OUTLINE,
          isLoading: isRechecking,
          disabled: state.kind === "loading" || isRechecking,
          onClick: handleRecheck,
        },
      ]}
    >
      <div data-testid="capacity-plan">
        {state.kind === "loading" ? (
          <div data-testid="capacity-plan-skeleton">
            <DetailListSkeleton fields={4} columns={1} />
          </div>
        ) : state.kind === "failed" || !words ? (
          <ErrorMessage
            message={state.kind === "failed" ? state.message : ""}
            whatFailed={translator.translateTemplate(
              CAPACITY_PLAN_COPY.loadFailed,
            )}
            onRefreshClick={handleRecheck}
          />
        ) : (
          <div className="space-y-4 text-sm">
            <p
              className="font-medium text-gray-900"
              data-testid="capacity-plan-next"
              data-profile={state.plan.recommended || ""}
            >
              {words.next}
            </p>
            {words.changes.map(
              (
                change: CapacityPlanWords["changes"][number],
                index: number,
              ): ReactElement => {
                return (
                  <div
                    key={index}
                    className="space-y-2"
                    data-testid="capacity-plan-change"
                  >
                    {change.lead ? (
                      <p className="text-gray-700">{change.lead}</p>
                    ) : (
                      <></>
                    )}
                    {change.code ? (
                      <CodeBlock
                        language="bash"
                        code={change.code}
                        showCopyButton={true}
                      />
                    ) : (
                      <></>
                    )}
                    {change.then && change.thenCode ? (
                      <>
                        <p className="text-gray-700">{change.then}</p>
                        <CodeBlock
                          language="bash"
                          code={change.thenCode}
                          showCopyButton={true}
                        />
                      </>
                    ) : (
                      <></>
                    )}
                  </div>
                );
              },
            )}
            <div className="space-y-2">
              <p className="font-semibold text-gray-900">
                {translator.translateTemplate(CAPACITY_PLAN_COPY.fitsTitle)}
              </p>
              <ul className="divide-y divide-gray-100 rounded-md border border-gray-200">
                {words.fits.map(
                  (row: CapacityPlanWords["fits"][number]): ReactElement => {
                    return (
                      <li
                        key={row.resource}
                        className="space-y-1 break-words px-4 py-3"
                        data-testid={`capacity-plan-fit-${row.resource}`}
                        data-fit={row.fit}
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <p className="font-semibold text-gray-900">
                            {translator.translateText(row.title) || row.title}
                          </p>
                          {/* The fit's English name, OneUptime's own word: the pill looks it up in the reader's language. */}
                          <Pill
                            text={row.fitName}
                            isUserContent={false}
                            tone={FIT_TONES[row.fit]}
                            size={PillSize.Small}
                            isDotHidden={true}
                          />
                        </div>
                        <p className="text-gray-700">{row.sentence}</p>
                      </li>
                    );
                  },
                )}
              </ul>
            </div>
            <div className="space-y-1" data-testid="capacity-plan-measured">
              <p className="font-semibold text-gray-900">
                {translator.translateTemplate(CAPACITY_PLAN_COPY.measuredTitle)}
              </p>
              {words.measured.map((sentence: string): ReactElement => {
                return (
                  <p key={sentence} className="text-gray-600">
                    {sentence}
                  </p>
                );
              })}
            </div>
            {checkedAtText ? (
              <p className="text-xs text-gray-500">
                {translator.translateTemplate(CAPACITY_PLAN_COPY.checkedAt, {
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

export default CapacityPlanCard;
