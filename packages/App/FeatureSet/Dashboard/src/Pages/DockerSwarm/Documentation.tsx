import PageComponentProps from "../PageComponentProps";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import AddResourceGuide, {
  ResourceGuideProps,
} from "../../Components/ResourceOnboarding/AddResourceGuide";
import DOCKER_SWARM_CLUSTER_ONBOARDING from "../../Components/DockerSwarm/DockerSwarmClusterOnboarding";
import DockerSwarmDocumentationCard from "../../Components/DockerSwarm/DocumentationCard";

const DockerSwarmDocumentation: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <Fragment>
      <AddResourceGuide
        onboarding={{
          ...DOCKER_SWARM_CLUSTER_ONBOARDING,
          renderGuide: (guideProps: ResourceGuideProps): ReactElement => {
            return (
              <DockerSwarmDocumentationCard
                title={guideProps.title}
                description={guideProps.description}
                clusterName={guideProps.name}
                isBare={guideProps.isBare}
                inputs={guideProps.inputs}
                lastStep={guideProps.lastStep}
              />
            );
          },
        }}
        title="Connect a Docker Swarm Cluster"
        description="Run the OneUptime Docker Swarm agent on a manager node. Pick how you install it, then follow the steps — the cluster appears automatically once the agent connects."
      />
    </Fragment>
  );
};

export default DockerSwarmDocumentation;
