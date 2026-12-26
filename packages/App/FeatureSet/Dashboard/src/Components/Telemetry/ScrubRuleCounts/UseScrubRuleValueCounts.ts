import ScrubRuleValueCountsApi from "./ScrubRuleValueCountsApi";
import {
  ScrubRuleOfDeletedService,
  ScrubRuleValueCountOfRule,
  ScrubRuleValueCountsAnswer,
  ScrubRuleValueCountSignal,
} from "Common/Types/Telemetry/ScrubRuleValueCounts";
import { useCallback, useEffect, useState } from "react";

/*
 * The counts of the rules a list shows (#10366): read each time the list
 * loads a page, for that page's rules. A read that fails says nothing of
 * any rule - "Not counted" - and the list draws as it would without it.
 * The same answer names the service of a rule whose service was deleted
 * (#20395).
 */
export interface ScrubRuleValueCountsState {
  // Undefined until a read answered.
  isChecked: boolean | undefined;
  countOf: (ruleId: string) => ScrubRuleValueCountOfRule | undefined;
  // The deleted service a rule is for; undefined for any other rule.
  deletedServiceNameOf: (ruleId: string) => string | undefined;
  // The rules the list now shows.
  setRuleIds: (ruleIds: Array<string>) => void;
}

export function useScrubRuleValueCounts(
  signal: ScrubRuleValueCountSignal,
): ScrubRuleValueCountsState {
  const [ruleIds, setRuleIdsState] = useState<Array<string>>([]);
  const [answer, setAnswer] = useState<ScrubRuleValueCountsAnswer | null>(null);

  useEffect(() => {
    if (ruleIds.length === 0) {
      setAnswer(null);
      return;
    }

    let isCurrent: boolean = true;

    ScrubRuleValueCountsApi.getCounts({ signal, scrubRuleIds: ruleIds })
      .then((read: ScrubRuleValueCountsAnswer) => {
        if (isCurrent) {
          setAnswer(read);
        }
      })
      .catch(() => {
        if (isCurrent) {
          setAnswer({
            since: "",
            days: 7,
            isChecked: false,
            rules: [],
            rulesOfDeletedServices: [],
          });
        }
      });

    return () => {
      isCurrent = false;
    };
  }, [signal, ruleIds.join(",")]);

  const setRuleIds: (ids: Array<string>) => void = useCallback(
    (ids: Array<string>): void => {
      setRuleIdsState(
        ids.map((id: string): string => {
          return id.toLowerCase();
        }),
      );
    },
    [],
  );

  const countOf: (ruleId: string) => ScrubRuleValueCountOfRule | undefined = (
    ruleId: string,
  ): ScrubRuleValueCountOfRule | undefined => {
    const id: string = ruleId.toLowerCase();

    return answer?.rules.find((rule: ScrubRuleValueCountOfRule): boolean => {
      return rule.scrubRuleId === id;
    });
  };

  const deletedServiceNameOf: (ruleId: string) => string | undefined = (
    ruleId: string,
  ): string | undefined => {
    const id: string = ruleId.toLowerCase();

    return answer?.rulesOfDeletedServices.find(
      (rule: ScrubRuleOfDeletedService): boolean => {
        return rule.scrubRuleId === id;
      },
    )?.serviceName;
  };

  return {
    isChecked: answer ? answer.isChecked : undefined,
    countOf,
    deletedServiceNameOf,
    setRuleIds,
  };
}
