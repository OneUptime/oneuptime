import PageComponentProps from "../PageComponentProps";
import { ONBOARDING_PAGE_CLASS_NAME } from "../../Components/GuidedSetup/OnboardingPage";
import PageMap from "../../Utils/PageMap";
import { recordProjectCreated } from "../../Utils/ProjectCreatedAnalytics";
import RouteMap from "../../Utils/RouteMap";
import RouteParams from "../../Utils/RouteParams";
import Route from "Common/Types/API/Route";
import SubscriptionPlan from "Common/Types/Billing/SubscriptionPlan";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONValue } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import EmptyState, {
  EmptyStateSize,
} from "Common/UI/Components/EmptyState/EmptyState";
import ModelForm, {
  FormType,
  ModelField,
} from "Common/UI/Components/Forms/ModelForm";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import Icon from "Common/UI/Components/Icon/Icon";
import Page from "Common/UI/Components/Page/Page";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import { getCreateProjectFormFields } from "Common/UI/Components/Project/CreateProjectFormFields";
import PendingProjectInvitations from "Common/UI/Components/ProjectInvitations/PendingProjectInvitations";
import { BILLING_ENABLED, getAllEnvVars } from "Common/UI/Config";
import GlobalConfigUtil from "Common/UI/Utils/GlobalConfig";
import LocalStorage from "Common/UI/Utils/LocalStorage";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import User from "Common/UI/Utils/User";
import Project from "Common/Models/DatabaseModels/Project";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * What a new project costs, on OneUptime Cloud, said where it is true: a
 * project needs no card on any plan, but on the Free plan checking a
 * website does - the first thing most people do (#8246). It said "No
 * credit card required." after "A project holds your monitors...", which
 * read as monitors being free. Short, beside the sentence before it: the
 * empty state's description holds 150 characters.
 */
export const WELCOME_CARD_LINE: string = translationKey(
  "A project needs no card. On the Free plan, checking a website needs a payment method.",
);

// The page's heading and its one-step trail.
export const WELCOME_PAGE_TITLE: string = translationKey(
  "Welcome to OneUptime",
);

// The three-stage roadmap shown on the first-run card so newcomers know what follows.
export interface WelcomeRoadmapStep {
  key: string;
  title: string;
  description: string;
}

export const WELCOME_ROADMAP_STEPS: ReadonlyArray<WelcomeRoadmapStep> = [
  {
    key: "create-project",
    title: translationKey("Create your workspace"),
    description: translationKey(
      "Give your team, product, or environment a dedicated project.",
    ),
  },
  {
    key: "choose-goals",
    title: translationKey("Choose your goals"),
    description: translationKey(
      "Pick what you want to set up first, from uptime checks to on-call alerts.",
    ),
  },
  {
    key: "verify",
    title: translationKey("Verify it works"),
    description: translationKey(
      "Follow short guided steps that confirm real checks and test notifications.",
    ),
  },
];

export interface ComponentProps extends PageComponentProps {
  onClickShowProjectModal: () => void;
  onProjectCreated?: ((project: Project) => void) | undefined;
}

const Welcome: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [canCreateProject, setCanCreateProject] = useState<boolean>(true);

  const projectInitialValues: FormValues<Project> = useMemo(() => {
    const promoCode: JSONValue = LocalStorage.getItem("promoCode");

    return promoCode
      ? ({
          paymentProviderPromoCode: promoCode.toString(),
        } as FormValues<Project>)
      : {};
  }, []);

  const projectFields: Array<ModelField<Project>> = useMemo(() => {
    return getCreateProjectFormFields({
      isBillingEnabled: BILLING_ENABLED,
      plans: BILLING_ENABLED
        ? SubscriptionPlan.getSubscriptionPlans(getAllEnvVars())
        : [],
    }) as Array<ModelField<Project>>;
  }, []);

  /*
   * Null until the invitations have been read - not zero. This page is the
   * whole of what someone sees right after signing up, and what belongs on it
   * depends entirely on whether an invitation is waiting: "create your first
   * project" is the wrong headline to put in front of somebody whose team has
   * already invited them. Holding the page on a loader for that one request is
   * worth more than showing the wrong thing and swapping it out underneath
   * them a moment later.
   */
  const [invitationCount, setInvitationCount] = useState<number | null>(null);

  useEffect(() => {
    if (User.isMasterAdmin()) {
      setCanCreateProject(true);
      return;
    }

    GlobalConfigUtil.fetchVars()
      .then((vars: { disableUserProjectCreation: boolean }) => {
        setCanCreateProject(!vars.disableUserProjectCreation);
      })
      .catch(() => {
        setCanCreateProject(true);
      });
  }, []);

  type OnInvitationAcceptedFunction = (projectId: ObjectID) => void;

  const onInvitationAccepted: OnInvitationAcceptedFunction = (
    projectId: ObjectID,
  ): void => {
    ProjectUtil.setLastAccessedProjectId(projectId);

    /*
     * A real page load rather than a client-side route change. The dashboard
     * read this user's projects on boot, before the membership was accepted,
     * and the project the route now names is not in that list - so the shell
     * would find no project to select and bounce straight back to this page.
     * Loading the app again is what puts the new project in front of them.
     */
    Navigation.navigate(
      new Route((RouteMap[PageMap.HOME] as Route).toString()).addRouteParam(
        RouteParams.ProjectID,
        projectId.toString(),
      ),
      {
        forceNavigate: true,
      },
    );
  };

  type GetContentBelowInvitationsFunction = () => ReactElement;

  const getContentBelowInvitations: GetContentBelowInvitationsFunction =
    (): ReactElement => {
      if (invitationCount === null) {
        return <PageSkeleton />;
      }

      /*
       * With an invitation on screen, creating a project stops being the point
       * of the page and becomes the alternative to it - so it is offered as a
       * quiet line under the invitations rather than as the full-height empty
       * state, which would otherwise compete with them for the same decision.
       */
      if (invitationCount > 0) {
        if (!canCreateProject) {
          return <></>;
        }

        return (
          <div
            className="mx-auto w-full max-w-3xl rounded-2xl border border-gray-200 bg-white px-6 py-5 text-center shadow-sm"
            id="create-project-alternative"
          >
            <p className="text-sm text-gray-600">
              {translator.translateText("Or start a project of your own.")}
            </p>
            <div className="mt-3 flex justify-center">
              {/*
               * A bordered button, centred under the sentence: it is the
               * only way out for a user who wants neither invitation, so it
               * has to read as a button.
               */}
              <Button
                icon={IconProp.Add}
                title={"Create Project"}
                buttonStyle={ButtonStyleType.NORMAL}
                onClick={() => {
                  props.onClickShowProjectModal();
                }}
                dataTestId="create-new-project-button"
              />
            </div>
          </div>
        );
      }

      if (!canCreateProject) {
        return (
          <EmptyState
            size={EmptyStateSize.Page}
            id="empty-state-project-creation-restricted"
            icon={IconProp.Lock}
            title={"Ask to join a project"}
            description={
              <>
                {translator.translateText(
                  "Only admins can create projects on this server. Ask your server admin to add you to one.",
                )}
              </>
            }
          />
        );
      }

      /*
       * Someone who has just signed up does not know what a project is, and
       * this page is all they see. Put the Create First Project form inline
       * directly on the page — no dead-end "No projects yet" screen or extra
       * modal click — with the three short stages that follow right beneath.
       */
      return (
        <section
          id="empty-state-no-projects"
          className="mx-auto my-8 w-full max-w-2xl overflow-hidden rounded-2xl border border-gray-200 bg-white shadow-sm"
        >
          <div className="px-6 pt-8 pb-6 text-center sm:px-10 sm:pt-10">
            <div className="mx-auto flex h-14 w-14 items-center justify-center rounded-2xl bg-indigo-50 ring-1 ring-inset ring-indigo-200">
              <Icon
                icon={IconProp.RocketLaunch}
                className="h-7 w-7 text-indigo-600"
              />
            </div>
            <h2 className="mt-5 text-2xl font-semibold tracking-tight text-gray-900">
              {translator.translateText("Create your first project")}
            </h2>
            <p className="mx-auto mt-2.5 max-w-xl text-sm leading-6 text-gray-600">
              {translator.translateText(
                "A project holds your monitors, incidents, status pages and team.",
              )}{" "}
              {/*
               * OneUptime Cloud only: a self-hosted server never asks for a
               * card. A project needs none, on any plan; checking a website
               * does on the Free plan, so the line says where "no card"
               * stops being true (#8246).
               */}
              {BILLING_ENABLED && (
                <span>{translator.translateText(WELCOME_CARD_LINE)}</span>
              )}
            </p>
          </div>
          <div
            className="px-6 pb-8 sm:px-10"
            data-testid="welcome-create-project-form"
          >
            <ModelForm<Project>
              modelType={Project}
              id="create-project-from"
              name="Create New Project"
              formType={FormType.Create}
              fields={projectFields}
              initialValues={projectInitialValues}
              submitButtonText="Create Project"
              maxPrimaryButtonWidth={true}
              saveRequestOptions={{
                isMultiTenantRequest: true,
              }}
              onSuccess={(project: Project) => {
                recordProjectCreated(project);
                if (project && props.onProjectCreated) {
                  props.onProjectCreated(project);
                }
              }}
            />
          </div>
          <div className="border-t border-gray-200 bg-gray-50 px-6 py-6 sm:px-10">
            <ol
              data-testid="welcome-roadmap"
              className="grid grid-cols-1 gap-5 sm:grid-cols-3"
            >
              {WELCOME_ROADMAP_STEPS.map(
                (step: WelcomeRoadmapStep, index: number): ReactElement => {
                  const isFirst: boolean = index === 0;

                  return (
                    <li
                      key={step.key}
                      data-testid={`welcome-roadmap-${step.key}`}
                      className="flex items-start gap-3 text-start sm:flex-col sm:gap-2"
                    >
                      <span
                        aria-hidden="true"
                        className={`flex h-7 w-7 flex-none items-center justify-center rounded-full text-xs font-semibold ${
                          isFirst
                            ? "bg-indigo-600 text-white"
                            : "border border-gray-300 bg-white text-gray-600"
                        }`}
                      >
                        {translator.formatNumber(index + 1)}
                      </span>
                      <div className="min-w-0">
                        <p className="text-sm font-semibold text-gray-900">
                          {translator.translateText(step.title)}
                        </p>
                        <p className="mt-0.5 text-xs leading-5 text-gray-600">
                          {translator.translateText(step.description)}
                        </p>
                      </div>
                    </li>
                  );
                },
              )}
            </ol>
          </div>
        </section>
      );
    };

  /*
   * One tree for every state of this page, so the invitations component keeps
   * the same position in it throughout. Returning early per state would give
   * React a different child at that slot each time and remount the component -
   * which would refetch the invitations on the very render its own load
   * triggered, and never settle.
   */
  /*
   * The first page after sign-up has a heading and a trail like every other
   * page (#9121): it opened on a bare "No projects", which read as a failed
   * load. Creating a project is its one primary action. The server setup
   * checklist a new server's admin needs is not drawn here: it sat above the
   * empty state as a second next step, and Home draws it above the new
   * project's quickstart, which is where Create Project leads.
   */
  return (
    <Page
      className={ONBOARDING_PAGE_CLASS_NAME}
      title={WELCOME_PAGE_TITLE}
      breadcrumbLinks={[
        {
          title: WELCOME_PAGE_TITLE,
          to: RouteMap[PageMap.WELCOME] as Route,
        },
      ]}
    >
      <PendingProjectInvitations
        className="mt-10 mb-6 mx-auto w-full max-w-3xl"
        onInvitationAccepted={onInvitationAccepted}
        onInvitationsLoaded={(count: number) => {
          setInvitationCount(count);
        }}
      />
      {getContentBelowInvitations()}
    </Page>
  );
};

export default Welcome;
