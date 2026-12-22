import PageComponentProps from "../PageComponentProps";
import React, { Fragment, FunctionComponent, ReactElement } from "react";
import AddResourceGuide, {
  ResourceGuideProps,
} from "../../Components/ResourceOnboarding/AddResourceGuide";
import OPENSTACK_CLOUD_ONBOARDING from "../../Components/OpenStack/OpenStackCloudOnboarding";
import OpenStackDocumentationCard from "../../Components/OpenStack/DocumentationCard";

const OpenStackDocumentation: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <Fragment>
      <AddResourceGuide
        onboarding={{
          ...OPENSTACK_CLOUD_ONBOARDING,
          renderGuide: (guideProps: ResourceGuideProps): ReactElement => {
            return (
              <OpenStackDocumentationCard
                title={guideProps.title}
                description={guideProps.description}
                cloudName={guideProps.name}
                isBare={guideProps.isBare}
                inputs={guideProps.inputs}
                lastStep={guideProps.lastStep}
              />
            );
          },
        }}
        title="Connect an OpenStack Cloud"
        description="Say how you deploy OpenStack, then follow the steps for it. The cloud appears by itself once its first data arrives."
      />
    </Fragment>
  );
};

export default OpenStackDocumentation;
