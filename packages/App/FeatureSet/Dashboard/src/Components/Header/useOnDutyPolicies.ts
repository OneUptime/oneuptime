import {
  countOnDutyPolicies,
  readOnDutyEscalationRules,
} from "../../Utils/MyOnCallPolicies";
import { HEADER_COUNT_SLOW_REFRESH_INTERVAL_IN_MS } from "./HeaderLiveCounts";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import { APP_API_URL } from "Common/UI/Config";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import {
  MutableRefObject,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * THE ON-CALL POLICIES THE PERSON IS ON DUTY FOR, KEPT UP TO DATE (#16254).
 *
 * In every project they may open, as the page the pill opens lists them (My
 * On-Call Policies): someone on call for one project is on call whichever
 * project they are looking at. Nothing announces a shift that starts or
 * ends, so they are read again now and then, while the page is on screen,
 * and on coming back to it. The server keeps an answer for a minute.
 */
export interface OnDutyPoliciesState {
  count: number;
  // Why they could not be read, until they are (API.getFriendlyMessage).
  error: string | null;
  readAgain: () => void;
}

const useOnDutyPolicies: () => OnDutyPoliciesState =
  (): OnDutyPoliciesState => {
    // Null until the server first answers.
    const [count, setCount] = useState<number | null>(null);
    const [error, setError] = useState<string | null>(null);
    const lastReadRef: MutableRefObject<number> = useRef<number>(0);

    const read: () => Promise<void> = useCallback(async (): Promise<void> => {
      lastReadRef.current += 1;
      const thisRead: number = lastReadRef.current;

      const isLate: () => boolean = (): boolean => {
        return thisRead !== lastReadRef.current;
      };

      try {
        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.get<JSONObject>({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              `/${new OnCallDutyPolicy().crudApiPath}/current-on-duty-escalation-policies`,
            ),
            data: {},
            headers: ModelAPI.getCommonHeaders({ isMultiTenantRequest: true }),
          });

        if (response.isFailure()) {
          throw response;
        }

        if (!isLate()) {
          setCount(
            countOnDutyPolicies(
              readOnDutyEscalationRules(response.jsonData as JSONObject),
            ),
          );
          setError(null);
        }
      } catch (err) {
        // What was last known stays: the pill never says off duty unasked.
        if (!isLate()) {
          setError(API.getFriendlyMessage(err));
        }
      }
    }, []);

    useEffect(() => {
      void read();

      return () => {
        lastReadRef.current += 1;
      };
    }, [read]);

    useVisibilityAwareInterval(read, HEADER_COUNT_SLOW_REFRESH_INTERVAL_IN_MS);

    return {
      count: count || 0,
      // One read of many that failed is not worth a word while one is known.
      error: count === null ? error : null,
      readAgain: (): void => {
        void read();
      },
    };
  };

export default useOnDutyPolicies;
