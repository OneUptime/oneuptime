import { getSloBreadcrumbs } from "../Utils/Breadcrumbs";
import { RouteUtil } from "../../../Utils/RouteMap";
import PageComponentProps from "../../PageComponentProps";
import SideMenu from "./SideMenu";
import ObjectID from "Common/Types/ObjectID";
import SliType from "Common/Types/ServiceLevelObjective/SliType";
import ModelPage from "Common/UI/Components/Page/ModelPage";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { Outlet, useParams } from "react-router-dom";

const SloViewLayout: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const { id } = useParams();
  const modelId: ObjectID = new ObjectID(id || "");
  const path: string = Navigation.getRoutePath(RouteUtil.getRoutes());

  /*
   * What the SLO measures, for its side menu: Monitors and Monitor Rules are
   * shown only for Monitor Uptime SLOs. Tracking the loaded sloId resets
   * sliType when moving to a different SLO while keeping it steady across
   * sub-page clicks on the same SLO so the menu never flickers (#11676).
   */
  const [loadedSliType, setLoadedSliType] = useState<{
    sloId: string;
    sliType: SliType | null;
  }>({ sloId: "", sliType: null });
  const sliType: SliType | null =
    id && loadedSliType.sloId === id ? loadedSliType.sliType : null;

  useEffect(() => {
    let isCurrent: boolean = true;

    if (!id) {
      return;
    }

    ModelAPI.getItem<ServiceLevelObjective>({
      modelType: ServiceLevelObjective,
      id: new ObjectID(id),
      select: {
        sliType: true,
      },
    })
      .then((slo: ServiceLevelObjective | null) => {
        if (isCurrent) {
          setLoadedSliType({
            sloId: id,
            sliType: slo?.sliType || null,
          });
        }
      })
      .catch(() => {
        // Keep the current type; no monitor-only entries flash on failure.
      });

    return () => {
      isCurrent = false;
    };
  }, [id, path]);

  return (
    <ModelPage
      title="SLO"
      modelType={ServiceLevelObjective}
      modelId={modelId}
      modelNameField="name"
      breadcrumbLinks={getSloBreadcrumbs(path)}
      sideMenu={<SideMenu modelId={modelId} sliType={sliType} />}
    >
      <Outlet />
    </ModelPage>
  );
};

export default SloViewLayout;
