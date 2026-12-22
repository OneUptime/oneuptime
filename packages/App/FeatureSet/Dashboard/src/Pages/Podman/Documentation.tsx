import PageComponentProps from "../PageComponentProps";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import AddResourceGuide, {
  ResourceGuideProps,
} from "../../Components/ResourceOnboarding/AddResourceGuide";
import PODMAN_HOST_ONBOARDING from "../../Components/Podman/PodmanHostOnboarding";
import PodmanDocumentationCard from "../../Components/Podman/DocumentationCard";

const PodmanDocumentation: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <Fragment>
      <AddResourceGuide
        onboarding={{
          ...PODMAN_HOST_ONBOARDING,
          renderGuide: (guideProps: ResourceGuideProps): ReactElement => {
            return (
              <PodmanDocumentationCard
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
        title="Connect a Podman Host"
        description="Run the OneUptime Podman agent on the host. Pick how you run it, then follow the steps — the host appears automatically once the agent connects."
      />
    </Fragment>
  );
};

export default PodmanDocumentation;
