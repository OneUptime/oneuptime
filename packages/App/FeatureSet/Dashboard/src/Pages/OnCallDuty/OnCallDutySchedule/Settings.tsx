import DuplicateModel from "Common/UI/Components/DuplicateModel/DuplicateModel";
import OnCallDutySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import OnCallDutyScheduleDuplicatePlan from "../../../Utils/DuplicatePlans/OnCallDutyScheduleDuplicatePlan";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import PageMap from "../../../Utils/PageMap";
import PageComponentProps from "../../PageComponentProps";
import React, { Fragment, FunctionComponent, ReactElement } from "react";

const OnCallDutyScheduleSettings: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  return (
    <Fragment>
      <div className="mt-5">
        <DuplicateModel<OnCallDutySchedule>
          plan={OnCallDutyScheduleDuplicatePlan}
          modelId={modelId}
          navigateToOnSuccess={RouteUtil.populateRouteParams(
            RouteMap[PageMap.ON_CALL_DUTY_SCHEDULES] as Route,
          )}
        />
      </div>
    </Fragment>
  );
};

export default OnCallDutyScheduleSettings;
