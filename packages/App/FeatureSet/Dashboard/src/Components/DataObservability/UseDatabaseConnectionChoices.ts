import ProbeUtil from "../../Utils/Probe";
import DataObservabilityApi from "./DataObservabilityApi";
import { getDatabaseAgentOptions } from "./DatabaseConnectionFields";
import Probe from "Common/Models/DatabaseModels/Probe";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { DataObservabilityDatabaseAgent } from "Common/Types/DataObservability/DataObservabilityApiTypes";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { useEffect, useMemo, useState } from "react";

/*
 * The project's own probes and its Database Agents, read once for a form
 * that asks how a database is reached (DatabaseConnectionFields). A list
 * that cannot be read is an empty one: the other ways in still work.
 */
export interface DatabaseConnectionChoices {
  isLoading: boolean;
  probeOptions: Array<DropdownOption>;
  agents: Array<DataObservabilityDatabaseAgent>;
  agentOptions: Array<DropdownOption>;
}

export default function useDatabaseConnectionChoices(): DatabaseConnectionChoices {
  const translator: Translator = useTranslator();
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [probeOptions, setProbeOptions] = useState<Array<DropdownOption>>([]);
  const [agents, setAgents] = useState<Array<DataObservabilityDatabaseAgent>>(
    [],
  );

  useEffect(() => {
    let isCurrent: boolean = true;

    const readProbes: Promise<void> = ProbeUtil.getProjectProbes({
      select: { _id: true, name: true },
      sort: { name: SortOrder.Ascending },
    })
      .then((probes: Array<Probe>): void => {
        if (isCurrent) {
          setProbeOptions(ProbeUtil.toDropdownOptions(probes));
        }
      })
      .catch((): void => {
        // Without probes, the other ways in remain.
      });

    const readAgents: Promise<void> = DataObservabilityApi.getDatabaseAgents()
      .then((result: Array<DataObservabilityDatabaseAgent>): void => {
        if (isCurrent) {
          setAgents(result);
        }
      })
      .catch((): void => {
        // Without agents, the other ways in remain.
      });

    void Promise.all([readProbes, readAgents]).finally((): void => {
      if (isCurrent) {
        setIsLoading(false);
      }
    });

    return () => {
      isCurrent = false;
    };
  }, []);

  const agentOptions: Array<DropdownOption> = useMemo(() => {
    return getDatabaseAgentOptions(agents, translator);
  }, [agents, translator]);

  return { isLoading, probeOptions, agents, agentOptions };
}
