import PageComponentProps from "../PageComponentProps";
import CloudAppsTable, {
  getAllAppsEnvironmentQuery,
} from "../../Components/AppPlatforms/CloudAppsTable";
import CLOUD_ENVIRONMENT_ONBOARDING from "../../Components/Cloud/CloudEnvironmentOnboarding";
import CLOUD_ENVIRONMENT_SHOWCASE from "../../Components/Cloud/CloudEnvironmentShowcase";
import AddResourceModal from "../../Components/ResourceOnboarding/AddResourceModal";
import ResourceShowcaseCard from "../../Components/ResourceShowcase/ResourceShowcaseCard";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * App Platforms > All Apps: every app on every platform - an ECS service, a
 * Cloud Run service, a Container App, an App Service app - one row each,
 * with whether it runs, the revision it runs, and its requests, errors and
 * latency. The apps of archived environments are left out, as the
 * environments are.
 *
 * A project with no environment yet sees what the product does and the way
 * to connect one, as All Environments shows it. The page asks how many
 * environments there are, not for them (#12685): the list finds its apps
 * through the environment each runs in (CloudAppsTable). It read every
 * environment first, the first 10,000, to ask for their apps by id.
 */
const AppPlatformsApps: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const [environmentCount, setEnvironmentCount] = useState<number | null>(null);
  const [error, setError] = useState<string>("");
  const [attempt, setAttempt] = useState<number>(0);
  const [isAddOpen, setIsAddOpen] = useState<boolean>(false);

  useEffect(() => {
    let ignore: boolean = false;
    setError("");

    ModelAPI.count<CloudResource>({
      modelType: CloudResource,
      query: getAllAppsEnvironmentQuery(),
    })
      .then((count: number): void => {
        if (!ignore) {
          setEnvironmentCount(count);
        }
      })
      .catch((err: Error): void => {
        if (!ignore) {
          setError(API.getFriendlyMessage(err));
        }
      });

    return (): void => {
      ignore = true;
    };
  }, [attempt]);

  if (error) {
    return (
      <ErrorMessage
        message={error}
        onRefreshClick={() => {
          setAttempt((count: number): number => {
            return count + 1;
          });
        }}
      />
    );
  }

  if (environmentCount === null) {
    return <PageSkeleton shape="table" />;
  }

  if (environmentCount === 0) {
    return (
      <Fragment>
        <ResourceShowcaseCard
          showcase={CLOUD_ENVIRONMENT_SHOWCASE}
          addButton={{
            title: CLOUD_ENVIRONMENT_ONBOARDING.addTitle,
            onClick: () => {
              setIsAddOpen(true);
            },
          }}
        />
        {isAddOpen ? (
          <AddResourceModal
            onboarding={CLOUD_ENVIRONMENT_ONBOARDING}
            onClose={() => {
              setIsAddOpen(false);
            }}
            onConnected={() => {
              // The new environment's apps are read with it.
              setAttempt((count: number): number => {
                return count + 1;
              });
            }}
          />
        ) : (
          <></>
        )}
      </Fragment>
    );
  }

  return <CloudAppsTable id="app-platforms-apps-table" />;
};

export default AppPlatformsApps;
