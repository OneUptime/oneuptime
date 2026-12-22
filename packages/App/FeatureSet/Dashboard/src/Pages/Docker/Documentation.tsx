import PageComponentProps from "../PageComponentProps";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import AddResourceGuide, {
  ResourceGuideProps,
} from "../../Components/ResourceOnboarding/AddResourceGuide";
import DOCKER_HOST_ONBOARDING from "../../Components/Docker/DockerHostOnboarding";
import DockerDocumentationCard from "../../Components/Docker/DocumentationCard";

const DockerDocumentation: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <Fragment>
      <AddResourceGuide
        onboarding={{
          ...DOCKER_HOST_ONBOARDING,
          renderGuide: (guideProps: ResourceGuideProps): ReactElement => {
            return (
              <DockerDocumentationCard
                title={guideProps.title}
                description={guideProps.description}
                hostName={guideProps.name}
                isBare={guideProps.isBare}
                inputs={guideProps.inputs}
                lastStep={guideProps.lastStep}
              />
            );
          },
        }}
        title="Connect a Docker Host"
        description="Run the OneUptime Docker agent on the host. Pick how you run it, then follow the steps — the host appears automatically once the agent connects."
      />
    </Fragment>
  );
};

export default DockerDocumentation;
