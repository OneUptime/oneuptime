import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import { useEffect, useState } from "react";

/*
 * Reads the project's incident states only when the project requires an
 * on-call policy when declaring an open incident (#11488), so Declare
 * Incident knows whether a picked (or template-supplied) Initial State starts
 * already acknowledged or resolved - which never pages on-call and leaves
 * On-Call Policy optional. Never prefills Initial State.
 */
export interface IncidentStatesForOnCallPolicyRequirement {
  incidentStates: Array<IncidentState>;
  isLoading: boolean;
}

const useIncidentStatesForOnCallPolicyRequirement: (
  isOnCallPolicyRequired: boolean,
) => IncidentStatesForOnCallPolicyRequirement = (
  isOnCallPolicyRequired: boolean,
): IncidentStatesForOnCallPolicyRequirement => {
  const [incidentStates, setIncidentStates] = useState<Array<IncidentState>>(
    [],
  );
  const [hasLoaded, setHasLoaded] = useState<boolean>(false);

  useEffect(() => {
    if (!isOnCallPolicyRequired) {
      setIncidentStates([]);
      setHasLoaded(false);
      return;
    }

    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      setIncidentStates([]);
      setHasLoaded(true);
      return;
    }

    let isCurrent: boolean = true;

    const loadStates: () => Promise<void> = async (): Promise<void> => {
      try {
        const result: ListResult<IncidentState> =
          await ModelAPI.getList<IncidentState>({
            modelType: IncidentState,
            query: {
              projectId: projectId,
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            select: {
              _id: true,
              order: true,
              isCreatedState: true,
              isAcknowledgedState: true,
              isResolvedState: true,
            },
            sort: {
              order: SortOrder.Ascending,
            },
          });

        if (isCurrent) {
          setIncidentStates(result.data || []);
        }
      } catch {
        // Unable to read states: fall back to Open and let the server decide.
        if (isCurrent) {
          setIncidentStates([]);
        }
      }

      if (isCurrent) {
        setHasLoaded(true);
      }
    };

    void loadStates();

    return () => {
      isCurrent = false;
    };
  }, [isOnCallPolicyRequired]);

  return {
    incidentStates: incidentStates,
    isLoading: isOnCallPolicyRequired && !hasLoaded,
  };
};

export default useIncidentStatesForOnCallPolicyRequirement;
