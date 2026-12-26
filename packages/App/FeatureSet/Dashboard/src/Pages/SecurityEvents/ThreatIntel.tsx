import PageComponentProps from "../PageComponentProps";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import AnalyticsModelTable from "Common/UI/Components/ModelTable/AnalyticsModelTable";
import FieldType from "Common/UI/Components/Types/FieldType";
import Pill from "Common/UI/Components/Pill/Pill";
import { Green, Red, Yellow } from "Common/Types/BrandColors";
import ThreatIntelFeed from "Common/Models/DatabaseModels/ThreatIntelFeed";
import ThreatIntelIndicator from "Common/Models/AnalyticsModels/ThreatIntelIndicator";
import SecurityEventConnection from "Common/Models/DatabaseModels/SecurityEventConnection";
import SecurityEventConnectorProvider from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import ThreatIntelFeedType, {
  THREAT_INTEL_LIST_MIN_POLL_INTERVAL_IN_MINUTES,
  readThreatIntelFeedType,
} from "Common/Types/SecurityEvent/ThreatIntelFeedType";
import {
  THREAT_INTEL_DEFAULT_POLL_INTERVAL_IN_MINUTES,
  THREAT_INTEL_MINIMUM_CONFIDENCE_MAX,
  THREAT_INTEL_MINIMUM_CONFIDENCE_MIN,
  THREAT_INTEL_POLL_INTERVAL_MAX_IN_MINUTES,
  THREAT_INTEL_POLL_INTERVAL_MIN_IN_MINUTES,
} from "Common/Types/SecurityEvent/ThreatIntelConstants";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { FormFieldCollapsibleSection } from "Common/UI/Components/Forms/Types/Field";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import { credentialAtAnotherAddress } from "Common/UI/Components/Forms/Utils/SavedCredentialField";
import {
  THREAT_INTEL_MATCH_WORDING,
  getSecurityMatchActionFields,
  getSecurityMatchFindingField,
  getListSignInChoices,
  getTaxiiSignInChoices,
} from "../../Components/SecurityEvents/SecurityMatchActionFields";
import {
  LIST_SIGN_IN_CLEAR_DESCRIPTION,
  LIST_SIGN_IN_FIELD_KEY,
  TAXII_SIGN_IN_CLEAR_DESCRIPTION,
  TAXII_SIGN_IN_FIELD_KEY,
  TAXII_SIGN_IN_FIELD_TITLE,
  TaxiiSignIn,
  getListSignIn,
  getTaxiiSignIn,
} from "../../Components/SecurityEvents/SecurityMatchRaises";
import {
  SecurityDetectionStatus,
  getThreatIntelFeedMessages,
  getThreatIntelFeedStatus,
} from "../../Components/SecurityEvents/SecurityDetectionStatus";
import {
  SecurityDetectionErrors,
  getViewErrorActionButton,
  useSecurityDetectionErrors,
} from "../../Components/SecurityEvents/SecurityDetectionErrorModal";
import {
  IndicatorConfidenceCell,
  IndicatorTypeCell,
  IndicatorValidUntilCell,
  getIndicatorTypeFilterOptions,
} from "../../Components/SecurityEvents/ThreatIntelIndicatorCells";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import { ActionButtonPlacement } from "Common/UI/Components/ActionButton/ActionButtonSchema";
import IconProp from "Common/Types/Icon/IconProp";
import Route from "Common/Types/API/Route";
import Navigation from "Common/UI/Utils/Navigation";
import { ErrorFunction, VoidFunction } from "Common/Types/FunctionTypes";
import { JSONObject } from "Common/Types/JSON";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import PageMap from "../../Utils/PageMap";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import ResellerPlanNotice from "../../Components/Billing/ResellerPlanNotice";
import SecurityEventsHowItWorksCard from "../../Components/SecurityEvents/HowItWorks/SecurityEventsHowItWorksCard";
import ThreatIntelRecommendedLists from "../../Components/SecurityEvents/ThreatIntelRecommendedLists";
import {
  THREAT_INTEL_FEED_TYPE_TEXTS,
  getPollIntervalAfterSourceChange,
  getThreatIntelFeedSource,
  getThreatIntelSourceChoices,
} from "../../Components/SecurityEvents/ThreatIntelSourcesCopy";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import ThreatIntelGuide from "../../Components/SecurityEvents/HowItWorks/ThreatIntelGuide";
import RelativeTimeCell from "../../Components/SecurityEvents/RelativeTimeCell";
import SecurityListNameCell, {
  SECURITY_LIST_NAME_COLUMN_MAX_WIDTH_CLASS_NAME,
} from "../../Components/SecurityEvents/SecurityListNameCell";
import { guideToMarkdown } from "../../Components/SecurityEvents/HowItWorks/SecurityEventsGuide";
import React, { FunctionComponent, ReactElement, useState } from "react";
import { drawsItsOwnLines } from "Common/UI/Components/Table/ColumnLineText";

/*
 * The description, the poll interval, the confidence floor and the
 * detection finding: folded under More fields on their steps.
 */
const advancedSection: FormFieldCollapsibleSection<ThreatIntelFeed> =
  getAdvancedFormSection<ThreatIntelFeed>();

/*
 * A list's own More fields: how sure the list is, which most people leave
 * empty (Medium). The List step then asks for the address alone.
 */
const listAdvancedSection: FormFieldCollapsibleSection<ThreatIntelFeed> =
  getAdvancedFormSection<ThreatIntelFeed>();

// A CrowdSec feed's own More fields: how sure its decisions are, as a list's.
const crowdSecAdvancedSection: FormFieldCollapsibleSection<ThreatIntelFeed> =
  getAdvancedFormSection<ThreatIntelFeed>();

/*
 * The sign-in a new feed's form picked, of its own source: a TAXII
 * server's (none, a token, a username and password) or a list's (none, or
 * a username and password, #11158). Null where the form asks none.
 */
function getFeedSignIn(
  values: FormValues<ThreatIntelFeed>,
): TaxiiSignIn | null {
  const source: ThreatIntelFeedType = getThreatIntelFeedSource(values);

  if (source === ThreatIntelFeedType.Taxii) {
    return getTaxiiSignIn(values);
  }

  if (source === ThreatIntelFeedType.List) {
    return getListSignIn(values);
  }

  return null;
}

function isListFeed(
  feed: ThreatIntelFeed | FormValues<ThreatIntelFeed>,
): boolean {
  return getThreatIntelFeedSource(feed) === ThreatIntelFeedType.List;
}

function isTaxiiFeed(
  feed: ThreatIntelFeed | FormValues<ThreatIntelFeed>,
): boolean {
  return getThreatIntelFeedSource(feed) === ThreatIntelFeedType.Taxii;
}

function isCrowdSecFeed(
  feed: ThreatIntelFeed | FormValues<ThreatIntelFeed>,
): boolean {
  return getThreatIntelFeedSource(feed) === ThreatIntelFeedType.CrowdSec;
}

/*
 * A new feed keeps only the secrets its sign-in uses. A token or password
 * typed for one answer, or one source, stays in the form when the reader
 * moves on: saved, it would sign in where they chose not to - sent with
 * every download of a list that asks none (#11158). A CrowdSec feed's one
 * secret is its bouncer's key (#11521).
 */
function keepChosenSecrets(
  feed: ThreatIntelFeed,
  formValues: FormValues<ThreatIntelFeed>,
): ThreatIntelFeed {
  if (isCrowdSecFeed(formValues)) {
    delete feed.basicAuthUsername;
    delete feed.basicAuthPassword;
    return feed;
  }

  const signIn: TaxiiSignIn | null = getFeedSignIn(formValues);

  if (signIn !== TaxiiSignIn.ApiToken) {
    delete feed.apiToken;
  }

  if (signIn !== TaxiiSignIn.BasicAuth) {
    delete feed.basicAuthUsername;
    delete feed.basicAuthPassword;
  }

  return feed;
}

const ThreatIntelPage: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  /*
   * Hooks run before the reseller gate below can return early — React
   * requires the same hooks in the same order on every render.
   */
  // A feed's last messages in full, from its row's View Error.
  const feedErrors: SecurityDetectionErrors<ThreatIntelFeed> =
    useSecurityDetectionErrors<ThreatIntelFeed>(getThreatIntelFeedMessages);

  const [currentlyEditingItem, setCurrentlyEditingItem] =
    useState<ThreatIntelFeed | null>(null);

  const [isLoading, setIsLoading] = useState<boolean>(false);

  /*
   * Bumped whenever the feeds change - one added from Free Lists, or added,
   * edited or deleted in the table - so the table and the tiles both read
   * them again.
   */
  const [feedsVersion, setFeedsVersion] = useState<number>(0);

  /*
   * How many feeds the project has, as the table first reads them: the
   * how-it-works card opens by itself only while there is none.
   */
  const [feedCount, setFeedCount] = useState<number | null>(null);

  const translator: Translator = useTranslator();

  const onFeedsChanged: () => void = (): void => {
    setFeedsVersion((version: number): number => {
      return version + 1;
    });
  };

  /*
   * Same reseller-telemetry gate as every other Security Events page —
   * indicators enrich and match telemetry-billed security events, so a
   * plan without telemetry features has nothing for them to act on.
   */
  const disableTelemetryForThisProject: boolean =
    props.currentProject?.reseller?.enableTelemetryFeatures === false;

  if (disableTelemetryForThisProject) {
    return (
      <ResellerPlanNotice
        project={props.currentProject}
        product="Security Events"
      />
    );
  }

  /*
   * The rotate-credential action writes through ModelAPI directly, which
   * ModelTable's own edit gating never sees — same discipline as the
   * Security Event Connections table's Update credentials action.
   */
  const updateGate: PermissionGateResult = PermissionGate.check(
    new ThreatIntelFeed(),
    ModelAction.Update,
  );

  const monitorCreateGate: PermissionGateResult = PermissionGate.check(
    new Monitor(),
    ModelAction.Create,
  );

  return (
    /*
     * The page's own vertical rhythm: without it the How-it-works card and
     * the table under it sit flush against each other.
     */
    <div className="space-y-6">
      <SecurityEventsHowItWorksCard
        guide={ThreatIntelGuide}
        listItemCount={feedCount}
      />

      <ThreatIntelRecommendedLists
        refreshToggle={String(feedsVersion)}
        onAdded={onFeedsChanged}
      />

      <ModelTable<ThreatIntelFeed>
        modelType={ThreatIntelFeed}
        // Enable or Disable in each row's ⋯ menu: the one that changes the row.
        rowSwitch={{ column: "isEnabled" }}
        query={{
          projectId: ProjectUtil.getCurrentProjectId()!,
        }}
        id="threat-intel-feeds-table"
        name="Security Events > Threat Intel Feeds"
        userPreferencesKey="threat-intel-feeds-table"
        // Each row's source, under its name.
        selectMoreFields={{ feedType: true }}
        isDeleteable={true}
        isEditable={true}
        isCreateable={true}
        isViewable={false}
        createEditModalWidth={ModalWidth.Large}
        sortBy="name"
        sortOrder={SortOrder.Ascending}
        cardProps={{
          title: "Threat Intel Feeds",
          description:
            "Where your indicators come from: lists, TAXII 2.1 collections, Google SecOps and CrowdSec's decisions. Matching events get threat.* attributes, and a match opens a case.",
        }}
        /*
         * A project with no feed has Free Lists right above: the empty table
         * points there first, then at a feed of its own.
         */
        emptyState={{
          description:
            "Add a free list above in one click, or create a feed that reads your own list, a TAXII collection, Google SecOps or CrowdSec.",
        }}
        onFetchSuccess={(_feeds: Array<ThreatIntelFeed>, total: number) => {
          // The first read decides the card; a search or filter after it does not.
          setFeedCount((count: number | null): number => {
            return count === null ? total : count;
          });
        }}
        refreshToggle={String(feedsVersion)}
        onCreateSuccess={async (item: ThreatIntelFeed) => {
          onFeedsChanged();
          return item;
        }}
        onItemDeleted={() => {
          onFeedsChanged();
        }}
        /*
         * A feed's source is set once, when it is added: the Edit form loads
         * it to show the source's own fields, and does not send it back.
         */
        onBeforeUpdate={async (item: ThreatIntelFeed) => {
          delete item.feedType;
          return item;
        }}
        onBeforeCreate={async (
          item: ThreatIntelFeed,
          _miscDataProps: JSONObject,
          formValues: JSONObject,
        ) => {
          return keepChosenSecrets(
            item,
            formValues as FormValues<ThreatIntelFeed>,
          );
        }}
        helpContent={{
          title: ThreatIntelGuide.guideTitle,
          description: ThreatIntelGuide.guideDescription,
          markdown: guideToMarkdown(ThreatIntelGuide),
        }}
        createInitialValues={{
          /*
           * Mirror the DB defaults (ThreatIntelFeed.ts): without these
           * the severity dropdowns' showIf sees undefined on a fresh
           * create form and hides fields whose toggles are actually on.
           */
          isEnabled: true,
          feedType: ThreatIntelFeedType.List,
          pollIntervalInMinutes: THREAT_INTEL_DEFAULT_POLL_INTERVAL_IN_MINUTES,
          minimumConfidence: 0,
          shouldCreateCase: true,
          shouldCreateAlert: true,
          shouldWriteDetectionFinding: true,
          shouldCreateIncident: false,
        }}
        /*
         * Where the indicators come from, then that source's own question -
         * a list's address, a TAXII collection or a Google SecOps
         * connection - then, for a TAXII collection, how to sign in to it,
         * and what a match does, as a detection rule asks it. Only the
         * source's own step is walked: a list feed is three steps, Source,
         * List and On Match. The Edit form starts at the feed's name, its
         * source set once, when it was added. What a match raises is one
         * choice (SecurityMatchActionFields); the description, the poll
         * interval, the confidence floor and the detection finding wait
         * under More fields, at their defaults.
         */
        formSteps={[
          { title: "Source", id: "source" },
          {
            title: "List",
            id: "list",
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return (
                getThreatIntelFeedSource(values) === ThreatIntelFeedType.List
              );
            },
          },
          {
            title: "TAXII Server",
            id: "taxii-server",
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return (
                getThreatIntelFeedSource(values) === ThreatIntelFeedType.Taxii
              );
            },
          },
          {
            title: "Google SecOps",
            id: "google-secops",
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return (
                getThreatIntelFeedSource(values) ===
                ThreatIntelFeedType.GoogleSecOps
              );
            },
          },
          // A CrowdSec feed's Local API and bouncer key, as a bouncer reads it (#11521).
          {
            title: "CrowdSec",
            id: "crowdsec",
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return isCrowdSecFeed(values);
            },
          },
          {
            title: TAXII_SIGN_IN_FIELD_TITLE,
            id: "sign-in",
            /*
             * A new TAXII or list feed's question (a list behind a sign-in,
             * #11158). An existing feed changes its secrets with Update
             * Credentials, so its Edit form walks this step only to show
             * the username it signs in with, when it has one.
             */
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              const source: ThreatIntelFeedType =
                getThreatIntelFeedSource(values);

              return (
                (source === ThreatIntelFeedType.Taxii ||
                  source === ThreatIntelFeedType.List) &&
                (getFeedSignIn(values) !== null ||
                  Boolean(values.basicAuthUsername))
              );
            },
          },
          { title: "On Match", id: "on-match" },
        ]}
        formFields={[
          {
            field: {
              feedType: true,
            },
            title: "Source",
            stepId: "source",
            description: "Where this feed's indicators come from.",
            fieldType: FormFieldSchemaType.RadioButton,
            radioButtonOptions: getThreatIntelSourceChoices(),
            required: true,
            // Set once: a feed of another source is a new feed.
            doNotShowWhenEditing: true,
            defaultValue: ThreatIntelFeedType.List,
            dataTestId: "threat-intel-feed-source",
            // A CrowdSec feed starts on its own poll interval, as long as nobody typed one.
            onChange: (
              value: unknown,
              currentValues: FormValues<ThreatIntelFeed>,
              setNewFormValues: (values: FormValues<ThreatIntelFeed>) => void,
            ): void => {
              const interval: number | null = getPollIntervalAfterSourceChange({
                from: getThreatIntelFeedSource(currentValues),
                to: readThreatIntelFeedType(value),
                interval: currentValues.pollIntervalInMinutes,
              });

              setNewFormValues({
                ...currentValues,
                feedType: value,
                ...(interval !== null
                  ? { pollIntervalInMinutes: interval }
                  : {}),
              } as FormValues<ThreatIntelFeed>);
            },
          },
          {
            field: {
              name: true,
            },
            title: "Name",
            stepId: "source",
            description:
              "How this feed appears in the list and on its indicators.",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "e.g. Partner threat feed",
            validation: {
              minLength: 2,
            },
          },
          {
            field: {
              isEnabled: true,
            },
            title: "Enabled",
            stepId: "source",
            description: "Disabled feeds are neither polled nor matched.",
            fieldType: FormFieldSchemaType.Toggle,
            required: false,
            /*
             * A new feed is polled: the create sends no isEnabled and the
             * column's default, on, is stored (#5158). Pausing is an edit.
             */
            doNotShowWhenCreating: true,
          },
          {
            field: {
              description: true,
            },
            title: "Description",
            stepId: "source",
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            placeholder: "What this feed carries and why it is subscribed.",
            collapsibleSection: advancedSection,
          },
          {
            field: {
              pollIntervalInMinutes: true,
            },
            title: "Poll Interval (Minutes)",
            stepId: "source",
            description:
              "How often the source is read for new indicators. Default 60, 5 for CrowdSec; a list is read every 15 minutes at most.",
            fieldType: FormFieldSchemaType.Number,
            required: true,
            placeholder: "e.g. 60",
            /*
             * Keeps the range identical to the service's own check
             * (ThreatIntelFeedService.validateFeed), so an out-of-range
             * value fails in the form instead of at submit.
             */
            validation: {
              minValue: THREAT_INTEL_POLL_INTERVAL_MIN_IN_MINUTES,
              maxValue: THREAT_INTEL_POLL_INTERVAL_MAX_IN_MINUTES,
            },
            // A list is downloaded whole: the service holds it to 15 minutes too.
            customValidation: (
              values: FormValues<ThreatIntelFeed>,
            ): string | null => {
              const minutes: number = Number(values.pollIntervalInMinutes);

              return getThreatIntelFeedSource(values) ===
                ThreatIntelFeedType.List &&
                Number.isFinite(minutes) &&
                minutes < THREAT_INTEL_LIST_MIN_POLL_INTERVAL_IN_MINUTES
                ? translator.translateTemplate(
                    "A list is read every {{minutes}} minutes at most.",
                    {
                      minutes: translator.formatNumber(
                        THREAT_INTEL_LIST_MIN_POLL_INTERVAL_IN_MINUTES,
                      ),
                    },
                  )
                : null;
            },
            collapsibleSection: advancedSection,
          },
          {
            field: {
              minimumConfidence: true,
            },
            title: "Minimum Confidence",
            stepId: "source",
            description:
              "Skip indicators whose STIX confidence is below this (0-100). 0 ingests everything; indicators that carry no confidence always pass.",
            fieldType: FormFieldSchemaType.Number,
            required: true,
            placeholder: "0",
            validation: {
              minValue: THREAT_INTEL_MINIMUM_CONFIDENCE_MIN,
              maxValue: THREAT_INTEL_MINIMUM_CONFIDENCE_MAX,
            },
            // A list's indicators all have the list's confidence, and a CrowdSec feed's the feed's.
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return !isListFeed(values) && !isCrowdSecFeed(values);
            },
            collapsibleSection: advancedSection,
          },
          {
            field: {
              listUrl: true,
            },
            title: "List URL",
            stepId: "list",
            description:
              "An https address that downloads a list: one IP address or range, domain, URL or file hash a line.",
            fieldType: FormFieldSchemaType.URL,
            required: (values: FormValues<ThreatIntelFeed>): boolean => {
              return (
                getThreatIntelFeedSource(values) === ThreatIntelFeedType.List
              );
            },
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return (
                getThreatIntelFeedSource(values) === ThreatIntelFeedType.List
              );
            },
            placeholder: "https://lists.example.com/blocklist.txt",
            disableSpellCheck: true,
          },
          /*
           * The secrets of a feed are replaced with Update Credentials. An
           * edit asks for them itself at another address, as they are only
           * sent to the one they were entered for.
           */
          credentialAtAnotherAddress<ThreatIntelFeed>("ThreatIntelFeed", {
            field: {
              basicAuthPassword: true,
            },
            title: "Basic Auth Password",
            stepId: "list",
            hideColumnDescription: true,
            fieldType: FormFieldSchemaType.Password,
            required: true,
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return isListFeed(values) && Boolean(values.basicAuthUsername);
            },
          }),
          {
            field: {
              indicatorConfidence: true,
            },
            title: "Confidence",
            stepId: "list",
            description:
              "How sure the list is, 1 to 100. A match is Critical at 90, High at 70, Medium at 40, Low below. Empty is Medium.",
            fieldType: FormFieldSchemaType.Number,
            required: false,
            placeholder: "e.g. 70",
            validation: {
              minValue: 1,
              maxValue: 100,
            },
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return (
                getThreatIntelFeedSource(values) === ThreatIntelFeedType.List
              );
            },
            collapsibleSection: listAdvancedSection,
          },
          {
            field: {
              apiRootUrl: true,
            },
            title: "TAXII API Root URL",
            stepId: "taxii-server",
            description:
              "The TAXII 2.1 API root, e.g. https://taxii.example.com/api1/. Collections are addressed beneath it.",
            fieldType: FormFieldSchemaType.Text,
            required: (values: FormValues<ThreatIntelFeed>): boolean => {
              return (
                getThreatIntelFeedSource(values) === ThreatIntelFeedType.Taxii
              );
            },
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return (
                getThreatIntelFeedSource(values) === ThreatIntelFeedType.Taxii
              );
            },
            placeholder: "https://taxii.example.com/api1/",
            disableSpellCheck: true,
          },
          credentialAtAnotherAddress<ThreatIntelFeed>("ThreatIntelFeed", {
            field: {
              apiToken: true,
            },
            title: "API Token",
            stepId: "taxii-server",
            hideColumnDescription: true,
            fieldType: FormFieldSchemaType.Password,
            required: false,
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return isTaxiiFeed(values) && !values.basicAuthUsername;
            },
          }),
          credentialAtAnotherAddress<ThreatIntelFeed>("ThreatIntelFeed", {
            field: {
              basicAuthPassword: true,
            },
            title: "Basic Auth Password",
            stepId: "taxii-server",
            hideColumnDescription: true,
            fieldType: FormFieldSchemaType.Password,
            required: true,
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return isTaxiiFeed(values) && Boolean(values.basicAuthUsername);
            },
          }),
          {
            field: {
              collectionId: true,
            },
            title: "Collection ID",
            stepId: "taxii-server",
            description: "ID of the collection to poll for indicator objects.",
            fieldType: FormFieldSchemaType.Text,
            required: (values: FormValues<ThreatIntelFeed>): boolean => {
              return (
                getThreatIntelFeedSource(values) === ThreatIntelFeedType.Taxii
              );
            },
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return (
                getThreatIntelFeedSource(values) === ThreatIntelFeedType.Taxii
              );
            },
            placeholder: "e.g. 91a7b528-80eb-42ed-a74d-c6fbd5a26116",
            disableSpellCheck: true,
          },
          {
            field: {
              securityEventConnection: true,
            },
            title: "Google SecOps Connection",
            stepId: "google-secops",
            description:
              "The connection whose key reads the indicators Google SecOps found. Its service account needs the Chronicle API Viewer role.",
            fieldType: FormFieldSchemaType.Dropdown,
            dropdownModal: {
              type: SecurityEventConnection,
              labelField: "name",
              valueField: "_id",
              query: { provider: SecurityEventConnectorProvider.GoogleSecOps },
            },
            required: (values: FormValues<ThreatIntelFeed>): boolean => {
              return (
                getThreatIntelFeedSource(values) ===
                ThreatIntelFeedType.GoogleSecOps
              );
            },
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return (
                getThreatIntelFeedSource(values) ===
                ThreatIntelFeedType.GoogleSecOps
              );
            },
            placeholder: "Choose a Google SecOps connection",
            sideLink: {
              text: "Connect Google SecOps",
              url: RouteUtil.populateRouteParams(
                RouteMap[PageMap.SECURITY_EVENTS_CONNECTIONS] as Route,
              ),
              openLinkInNewTab: false,
            },
          },
          /*
           * A CrowdSec feed (#11521) reads its Local API as a bouncer does:
           * the address a bouncer's api_url names and a key of a bouncer of
           * its own. The same columns a TAXII feed keeps its root and token
           * in, asked in CrowdSec's words; each field is shown for its own
           * source alone.
           */
          {
            field: {
              apiRootUrl: true,
            },
            title: "Local API URL",
            stepId: "crowdsec",
            description:
              "Where OneUptime reaches CrowdSec's Local API, as a bouncer's api_url. Use https wherever it crosses a network.",
            fieldType: FormFieldSchemaType.URL,
            required: (values: FormValues<ThreatIntelFeed>): boolean => {
              return isCrowdSecFeed(values);
            },
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return isCrowdSecFeed(values);
            },
            placeholder: "http://127.0.0.1:8080",
            disableSpellCheck: true,
          },
          credentialAtAnotherAddress<ThreatIntelFeed>("ThreatIntelFeed", {
            field: {
              apiToken: true,
            },
            title: "Bouncer API Key",
            stepId: "crowdsec",
            hideColumnDescription: true,
            fieldType: FormFieldSchemaType.Password,
            required: true,
            showIf: isCrowdSecFeed,
          }),
          {
            field: {
              apiToken: true,
            },
            title: "Bouncer API Key",
            stepId: "crowdsec",
            description:
              "What sudo cscli bouncers add oneuptime-threat-intel prints: a bouncer of OneUptime's own. It is never shown again.",
            fieldType: FormFieldSchemaType.Password,
            required: (values: FormValues<ThreatIntelFeed>): boolean => {
              return isCrowdSecFeed(values);
            },
            // Never read back: Update Credentials replaces it.
            doNotShowWhenEditing: true,
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return isCrowdSecFeed(values);
            },
          },
          {
            field: {
              indicatorConfidence: true,
            },
            title: "Confidence",
            stepId: "crowdsec",
            description:
              "How sure CrowdSec's decisions are, 1 to 100. A match is Critical at 90, High at 70, Medium at 40, Low below. Empty is Medium.",
            fieldType: FormFieldSchemaType.Number,
            required: false,
            placeholder: "e.g. 70",
            validation: {
              minValue: 1,
              maxValue: 100,
            },
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return isCrowdSecFeed(values);
            },
            collapsibleSection: crowdSecAdvancedSection,
          },
          /*
           * How OneUptime signs in: one choice where a token, a username and
           * a password were asked at once. A new feed's only: stored
           * secrets are never read back, so an existing feed changes them
           * with Update Credentials, which offers the same answers.
           */
          {
            overrideField: {
              basicAuthUsername: true,
            },
            overrideFieldKey: TAXII_SIGN_IN_FIELD_KEY,
            formOnly: true,
            title: TAXII_SIGN_IN_FIELD_TITLE,
            stepId: "sign-in",
            fieldType: FormFieldSchemaType.RadioButton,
            radioButtonOptions: getTaxiiSignInChoices(),
            required: true,
            hideColumnDescription: true,
            doNotShowWhenEditing: true,
            defaultValue: TaxiiSignIn.Anonymous,
            dataTestId: "taxii-sign-in",
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return (
                getThreatIntelFeedSource(values) === ThreatIntelFeedType.Taxii
              );
            },
          },
          /*
           * A list's: none, or a username and password - CrowdSec's
           * blocklist integrations ask for one (#11158). A list takes no
           * bearer token.
           */
          {
            overrideField: {
              basicAuthUsername: true,
            },
            overrideFieldKey: LIST_SIGN_IN_FIELD_KEY,
            formOnly: true,
            title: TAXII_SIGN_IN_FIELD_TITLE,
            stepId: "sign-in",
            fieldType: FormFieldSchemaType.RadioButton,
            radioButtonOptions: getListSignInChoices(),
            required: true,
            hideColumnDescription: true,
            doNotShowWhenEditing: true,
            defaultValue: TaxiiSignIn.Anonymous,
            dataTestId: "list-sign-in",
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return (
                getThreatIntelFeedSource(values) === ThreatIntelFeedType.List
              );
            },
          },
          {
            field: {
              apiToken: true,
            },
            title: "API Token",
            stepId: "sign-in",
            description:
              "A bearer token for collections that need one. It is never shown again; use Update Credentials to replace it.",
            fieldType: FormFieldSchemaType.Password,
            /*
             * A TAXII collection's alone: the token answer outlives a change
             * of source in the form, and a list or a CrowdSec feed asks
             * nothing of it.
             */
            required: (values: FormValues<ThreatIntelFeed>): boolean => {
              return getFeedSignIn(values) === TaxiiSignIn.ApiToken;
            },
            /*
             * The column has ColumnAccessControl read: [], so an edit form
             * can never prefill it; showing an empty field on edit would
             * silently blank the stored secret on every unrelated change.
             */
            doNotShowWhenEditing: true,
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return getFeedSignIn(values) === TaxiiSignIn.ApiToken;
            },
          },
          {
            field: {
              basicAuthUsername: true,
            },
            title: "Basic Auth Username",
            stepId: "sign-in",
            fieldType: FormFieldSchemaType.Text,
            required: (values: FormValues<ThreatIntelFeed>): boolean => {
              return getFeedSignIn(values) === TaxiiSignIn.BasicAuth;
            },
            /*
             * The column's sentence says to leave it empty for anonymous or
             * token access: the Sign-in choice above says that now.
             */
            hideColumnDescription: true,
            disableSpellCheck: true,
            /*
             * Asked of a new feed that signs in with it, and shown on an
             * existing feed that has one (the sign-in choice is a new
             * feed's only).
             */
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              const signIn: TaxiiSignIn | null = getFeedSignIn(values);

              return signIn === null
                ? Boolean(values.basicAuthUsername)
                : signIn === TaxiiSignIn.BasicAuth;
            },
          },
          {
            field: {
              basicAuthPassword: true,
            },
            title: "Basic Auth Password",
            stepId: "sign-in",
            description:
              "Encrypted at rest and never returned by the API — use the row's Update Credentials action to rotate it later.",
            fieldType: FormFieldSchemaType.Password,
            required: (values: FormValues<ThreatIntelFeed>): boolean => {
              return getFeedSignIn(values) === TaxiiSignIn.BasicAuth;
            },
            doNotShowWhenEditing: true,
            showIf: (values: FormValues<ThreatIntelFeed>): boolean => {
              return getFeedSignIn(values) === TaxiiSignIn.BasicAuth;
            },
          },
          ...getSecurityMatchActionFields<ThreatIntelFeed>(
            THREAT_INTEL_MATCH_WORDING,
          ),
          getSecurityMatchFindingField<ThreatIntelFeed>(
            THREAT_INTEL_MATCH_WORDING,
            advancedSection,
          ),
        ]}
        showRefreshButton={true}
        searchableFields={["name", "description"]}
        showViewIdButton={true}
        actionButtons={[
          // On a feed whose poll or check left a message, the row's button.
          getViewErrorActionButton<ThreatIntelFeed>({
            getMessages: getThreatIntelFeedMessages,
            show: feedErrors.show,
          }),
          {
            title: "Create Monitor",
            buttonStyleType: ButtonStyleType.NORMAL,
            icon: IconProp.AltGlobe,
            // In the row's menu, as on Detection Rules: set up once, not what a feed's row is for.
            placement: ActionButtonPlacement.MoreMenu,
            disabled: !monitorCreateGate.isAllowed,
            tooltip: monitorCreateGate.isAllowed
              ? "Create a Security Events monitor watching this feed's Threat Intel findings — alert on rate, not just occurrence."
              : monitorCreateGate.disabledReason ||
                "You do not have permission to create monitors.",
            onClick: (
              item: ThreatIntelFeed,
              onCompleteAction: VoidFunction,
            ) => {
              /*
               * Deep link, not an inline create — the DetectionRules
               * rationale: the monitor create page is where the
               * pay-as-you-go consent and the criteria builder live.
               */
              Navigation.navigate(
                (
                  RouteUtil.populateRouteParams(
                    RouteMap[PageMap.MONITOR_CREATE] as Route,
                  ) as Route
                ).addQueryParams({
                  threatIntelFeedId: item._id?.toString() || "",
                }),
              );
              onCompleteAction();
            },
          },
          {
            title: "Update Credentials",
            buttonStyleType: ButtonStyleType.OUTLINE,
            icon: IconProp.Key,
            /*
             * In the row's menu: a token is rotated now and then, and as a
             * TAXII feed's one button it put Edit in the menu on that row
             * alone.
             */
            placement: ActionButtonPlacement.MoreMenu,
            /*
             * A TAXII feed and a list sign in - a list behind a sign-in,
             * such as a CrowdSec blocklist integration (#11158) - and a
             * CrowdSec feed reads with its bouncer's key (#11521); Google
             * SecOps signs in with its connection.
             */
            isVisible: (item: ThreatIntelFeed): boolean => {
              return (
                getThreatIntelFeedSource(item) === ThreatIntelFeedType.Taxii ||
                isListFeed(item) ||
                isCrowdSecFeed(item)
              );
            },
            disabled: !updateGate.isAllowed,
            tooltip: updateGate.isAllowed
              ? "Replace this feed's API token or basic-auth password. Stored secrets can never be read back, so rotating them needs its own door."
              : updateGate.disabledReason ||
                "You do not have permission to update threat intel feeds.",
            onClick: (
              item: ThreatIntelFeed,
              onCompleteAction: VoidFunction,
              onError: ErrorFunction,
            ) => {
              try {
                setCurrentlyEditingItem(item);
                onCompleteAction();
              } catch (err) {
                onCompleteAction();
                onError(err as Error);
              }
            },
          },
        ]}
        filters={[
          {
            field: {
              name: true,
            },
            type: FieldType.Text,
            title: "Name",
          },
          {
            field: {
              isEnabled: true,
            },
            type: FieldType.Boolean,
            title: "Enabled",
          },
        ]}
        columns={[
          /*
           * The feed's name, with where its indicators come from under it
           * ("TAXII collection"): one column, where the source had one of
           * its own and the table ran past its card at 1280 (#5246).
           */
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Text,
            wrapContent: true,
            wrapMaxWidthClassName:
              SECURITY_LIST_NAME_COLUMN_MAX_WIDTH_CLASS_NAME,
            // Each of its lines already reads its own way.
            getLineText: drawsItsOwnLines,
            getElement: (item: ThreatIntelFeed): ReactElement => {
              return (
                <SecurityListNameCell
                  name={item.name || ""}
                  detailParts={[
                    translator.translateText(
                      THREAT_INTEL_FEED_TYPE_TEXTS[
                        getThreatIntelFeedSource(item)
                      ].title,
                    ),
                  ]}
                  detailTestId="threat-intel-feed-source-cell"
                />
              );
            },
          },
          {
            field: {
              isEnabled: true,
            },
            title: "Status",
            type: FieldType.Boolean,
            /*
             * Whether the feed works, not only whether it is on: a failed
             * poll or check reads red here, with View Error on its row
             * (SecurityDetectionStatus). It reads the error columns below,
             * which the table selects even while they are hidden.
             */
            getElement: (item: ThreatIntelFeed): ReactElement => {
              const status: SecurityDetectionStatus =
                getThreatIntelFeedStatus(item);

              return (
                <Pill
                  color={status.color}
                  text={status.text}
                  tooltip={status.tooltip}
                />
              );
            },
          },
          /*
           * When it last polled and last matched, as how long ago ("5
           * minutes ago", the date and time under the pointer): two columns
           * of full dates ("Oct 27 2026, 11:52 AM GMT", some 210px each) ran
           * the table past its card at 1280, Last Match and Last Poll
           * Summary under the row's buttons (#5246). Still dates to the
           * table: kept whole when it gives way, sorted by the date.
           */
          {
            field: {
              lastPolledAt: true,
            },
            title: "Last Polled",
            type: FieldType.DateTime,
            noValueMessage: "Never",
            getElement: (item: ThreatIntelFeed): ReactElement => {
              return <RelativeTimeCell date={item.lastPolledAt} />;
            },
          },
          {
            field: {
              lastMatchAt: true,
            },
            title: "Last Match",
            type: FieldType.DateTime,
            noValueMessage: "Never",
            getElement: (item: ThreatIntelFeed): ReactElement => {
              return <RelativeTimeCell date={item.lastMatchAt} />;
            },
          },
          /*
           * One line, cut short with the whole summary under the pointer:
           * as a paragraph it made every row of a wide table as tall as its
           * longest summary, in a column the card had scrolled out of view.
           */
          {
            field: {
              lastPollSummary: true,
            },
            title: "Last Poll Summary",
            type: FieldType.Text,
            /*
             * Under the feed's status, where the list does not fit its card
             * (TableFit): in German at 1280px, beside the side menu, it ran
             * past the card under the row's buttons.
             */
            hideBelowLargeScreen: true,
            foldInto: "isEnabled",
          },
          /*
           * The rest start hidden (Customize Columns brings them back): the
           * interval is the feed's setting, and the two messages, empty while
           * the feed works, show through the Status and View Error. The
           * matching side stays separate from the polling side, so a broken
           * TAXII server and a broken match query are told apart.
           */
          {
            field: {
              pollIntervalInMinutes: true,
            },
            title: "Interval (Minutes)",
            type: FieldType.Number,
            isHiddenByDefault: true,
          },
          {
            field: {
              lastError: true,
            },
            title: "Last Error",
            type: FieldType.LongText,
            wrapContent: true,
            isHiddenByDefault: true,
          },
          {
            field: {
              lastEvaluatedAt: true,
            },
            title: "Last Evaluated",
            type: FieldType.DateTime,
            noValueMessage: "Never",
            isHiddenByDefault: true,
          },
          {
            field: {
              lastMatchError: true,
            },
            title: "Last Match Error",
            type: FieldType.LongText,
            wrapContent: true,
            isHiddenByDefault: true,
          },
        ]}
      />

      <AnalyticsModelTable<ThreatIntelIndicator>
        modelType={ThreatIntelIndicator}
        id="threat-intel-indicators-table"
        name="Security Events > Threat Intel Indicators"
        singularName="Indicator"
        pluralName="Indicators"
        userPreferencesKey="threat-intel-indicators-table"
        isDeleteable={false}
        isEditable={false}
        isCreateable={false}
        isViewable={false}
        cardProps={{
          title: "Indicators",
          description:
            "Indicators from the feeds above. An indicator can briefly appear twice, and expired or revoked ones stay listed for a while but are never matched.",
        }}
        query={{
          projectId: ProjectUtil.getCurrentProjectId()!,
        }}
        sortBy="validFrom"
        sortOrder={SortOrder.Descending}
        noItemsMessage={
          "No indicators ingested yet. Indicators appear here after a feed's first successful poll."
        }
        showRefreshButton={true}
        showViewIdButton={false}
        filters={[
          {
            field: { indicatorType: true },
            type: FieldType.Dropdown,
            title: "Type",
            // A pick of the types, named as the column names them.
            filterDropdownOptions: getIndicatorTypeFilterOptions(),
          },
          {
            field: { indicatorValue: true },
            type: FieldType.Text,
            title: "Value",
          },
          {
            field: { feedName: true },
            type: FieldType.Text,
            title: "Feed",
          },
          {
            field: { revoked: true },
            type: FieldType.Boolean,
            title: "Revoked",
          },
        ]}
        columns={[
          {
            field: { indicatorValue: true },
            title: "Value",
            type: FieldType.Text,
          },
          {
            field: { indicatorType: true },
            title: "Type",
            type: FieldType.Text,
            // "IPv4 address", as the guide names it; the stored type on hover.
            getElement: (item: ThreatIntelIndicator): ReactElement => {
              return <IndicatorTypeCell type={item.indicatorType} />;
            },
            getExportValue: (item: ThreatIntelIndicator): string => {
              return item.indicatorType || "";
            },
          },
          {
            field: { revoked: true },
            title: "Status",
            type: FieldType.Boolean,
            getElement: (item: ThreatIntelIndicator): ReactElement => {
              if (item.revoked) {
                return <Pill color={Red} text="Revoked" />;
              }

              /*
               * Defensive parse: the analytics wire hands DateTime64
               * values back as strings.
               */
              const validUntilMillis: number = new Date(
                item.validUntil as unknown as string,
              ).getTime();

              if (
                Number.isFinite(validUntilMillis) &&
                validUntilMillis <= Date.now()
              ) {
                /*
                 * An indicator's own Expired (MeaningKeys): worded to
                 * agree with its Active and Revoked, as a token's is not.
                 */
                return (
                  <Pill color={Yellow} text="Expired (threat indicator)" />
                );
              }

              return <Pill color={Green} text="Active" />;
            },
          },
          {
            field: { feedName: true },
            title: "Feed",
            type: FieldType.Text,
          },
          {
            field: { confidence: true },
            title: "Confidence",
            type: FieldType.Number,
            /*
             * STIX's 0 is "not specified", and an unscored indicator matches
             * as Medium: "Not scored", as the threat levels name it, not a
             * 0 that reads as the lowest confidence.
             */
            getElement: (item: ThreatIntelIndicator): ReactElement => {
              return <IndicatorConfidenceCell confidence={item.confidence} />;
            },
            getExportValue: (item: ThreatIntelIndicator): string => {
              return item.confidence === undefined || item.confidence === null
                ? ""
                : String(item.confidence);
            },
          },
          // Valid Until says when an indicator stops matching; this, when it began.
          {
            field: { validFrom: true },
            title: "Valid From",
            type: FieldType.DateTime,
            isHiddenByDefault: true,
          },
          /*
           * When it stops matching, as how far off ("in 29 days", the date
           * and time under the pointer), or how long ago for one that has
           * expired; none, the quiet dash.
           */
          {
            field: { validUntil: true },
            title: "Valid Until",
            type: FieldType.DateTime,
            getElement: (item: ThreatIntelIndicator): ReactElement => {
              return <IndicatorValidUntilCell validUntil={item.validUntil} />;
            },
          },
        ]}
      />

      {currentlyEditingItem && (
        <BasicFormModal
          title={"Update Credentials"}
          name="Security Events > Update Threat Intel Feed Credentials"
          isLoading={isLoading}
          onClose={() => {
            setIsLoading(false);
            return setCurrentlyEditingItem(null);
          }}
          onSubmit={async (data: JSONObject) => {
            try {
              setIsLoading(true);

              /*
               * The chosen mode REPLACES the feed's authentication
               * outright: setting one credential kind explicitly clears
               * the other (and Anonymous clears both). This is what
               * makes switching auth methods possible at all — stored
               * secrets are write-only, and TaxiiClient prefers a token
               * over basic auth whenever one is stored, so a leftover
               * secret would silently win over the one the user means
               * to use. The server enforces the same either/or rule.
               */
              const mode: string = String(data["authenticationMode"] || "");

              let update: JSONObject | null = null;

              if (isCrowdSecFeed(currentlyEditingItem)) {
                // A bouncer's new key: its next poll reads every decision again (ThreatIntelFeedService).
                update = data["apiToken"]
                  ? { apiToken: data["apiToken"] }
                  : null;
              } else if (mode === "api-token" && data["apiToken"]) {
                update = {
                  apiToken: data["apiToken"],
                  basicAuthUsername: null,
                  basicAuthPassword: null,
                };
              } else if (mode === "basic-auth" && data["basicAuthPassword"]) {
                update = {
                  apiToken: null,
                  ...(data["basicAuthUsername"]
                    ? { basicAuthUsername: data["basicAuthUsername"] }
                    : {}),
                  basicAuthPassword: data["basicAuthPassword"],
                };
              } else if (mode === "anonymous") {
                update = {
                  apiToken: null,
                  basicAuthUsername: null,
                  basicAuthPassword: null,
                };
              }

              if (update) {
                await ModelAPI.updateById<ThreatIntelFeed>({
                  modelType: ThreatIntelFeed,
                  id: currentlyEditingItem.id!,
                  data: update,
                });
              }

              setCurrentlyEditingItem(null);
            } catch {
              // do nothing
            }

            setIsLoading(false);
          }}
          formProps={{
            initialValues: {},
            fields: isCrowdSecFeed(currentlyEditingItem)
              ? [
                  {
                    field: {
                      apiToken: true,
                    },
                    title: "Bouncer API Key",
                    description:
                      "A new bouncer's key. Encrypted at rest and never returned by the API: the feed then reads every decision again.",
                    fieldType: FormFieldSchemaType.Password,
                    required: true,
                    placeholder: "Paste the new key",
                  },
                ]
              : [
                  /*
                   * The answers a new feed's Sign-in offers, in the same words;
                   * here No sign-in clears what is stored.
                   */
                  {
                    field: {
                      authenticationMode: true,
                    },
                    title: TAXII_SIGN_IN_FIELD_TITLE,
                    description: isListFeed(currentlyEditingItem)
                      ? "How OneUptime signs in to download the list. No sign-in clears what is stored."
                      : "How OneUptime signs in to the TAXII server. Changing it clears the secret of the other kind.",
                    fieldType: FormFieldSchemaType.RadioButton,
                    // A list takes no bearer token (#11158).
                    radioButtonOptions: isListFeed(currentlyEditingItem)
                      ? getListSignInChoices({
                          anonymousDescription: LIST_SIGN_IN_CLEAR_DESCRIPTION,
                        })
                      : getTaxiiSignInChoices({
                          anonymousDescription: TAXII_SIGN_IN_CLEAR_DESCRIPTION,
                        }),
                    required: true,
                  },
                  {
                    field: {
                      apiToken: true,
                    },
                    title: "API Token",
                    description:
                      "The new bearer token. Encrypted at rest and never returned by the API — once saved it cannot be retrieved.",
                    fieldType: FormFieldSchemaType.Password,
                    required: true,
                    placeholder: "Paste the new token",
                    showIf: (values: FormValues<JSONObject>): boolean => {
                      return values["authenticationMode"] === "api-token";
                    },
                  },
                  {
                    field: {
                      basicAuthUsername: true,
                    },
                    title: "Basic Auth Username",
                    description:
                      "Leave empty to keep the currently stored username.",
                    fieldType: FormFieldSchemaType.Text,
                    required: false,
                    placeholder: "Leave empty to keep the current username",
                    showIf: (values: FormValues<JSONObject>): boolean => {
                      return values["authenticationMode"] === "basic-auth";
                    },
                  },
                  {
                    field: {
                      basicAuthPassword: true,
                    },
                    title: "Basic Auth Password",
                    description:
                      "The new basic-auth password. Encrypted at rest and never returned by the API.",
                    fieldType: FormFieldSchemaType.Password,
                    required: true,
                    placeholder: "Enter the new password",
                    showIf: (values: FormValues<JSONObject>): boolean => {
                      return values["authenticationMode"] === "basic-auth";
                    },
                  },
                ],
          }}
        />
      )}

      {feedErrors.element}
    </div>
  );
};

export default ThreatIntelPage;
