import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import { FormFieldCollapsibleSection } from "Common/UI/Components/Forms/Types/Field";
import PageComponentProps from "../../PageComponentProps";
import StatusPageCustomCode from "./CustomHtmlCss";
import HistoryChartBarColorPreview from "../../../Components/StatusPage/HistoryChartBarColorPreview";
import {
  addRecommendedBarColorRules,
  formatRuleUptimePercent,
} from "../../../Components/StatusPage/HistoryChartBarColorPreviewModel";
import SearchEngineIndexingCard from "../../../Components/StatusPage/SearchEngineIndexingCard";
import StatusPageLivePreview from "../../../Components/StatusPage/StatusPageLivePreview";
import StatusPageThemeCard from "../../../Components/StatusPage/StatusPageThemeCard";
import StatusPageVisualThemeCard from "../../../Components/StatusPage/StatusPageVisualThemeCard";
import {
  STATUS_PAGE_APPEARANCE_TAB_NAMES,
  STATUS_PAGE_APPEARANCE_TAB_QUERY_PARAM,
  StatusPageAppearanceTab,
  readStatusPageAppearanceTab,
} from "../../../Components/StatusPage/StatusPageViewTabs";
import {
  getStatusPageLanguageLabel,
  STATUS_PAGE_LANGUAGE_OPTIONS,
} from "../../../Components/StatusPage/StatusPageLanguageOptions";
import StatusPageBrandingCopy, {
  BRANDING_ADVANCED_SECTION_TEST_ID,
  BrandingAdvancedValues,
  USE_RECOMMENDED_RULES_EMPTY_STATE_TEST_ID,
  getBrandingAdvancedItems,
} from "../../../Components/StatusPage/StatusPageBrandingCopy";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import BadDataException from "Common/Types/Exception/BadDataException";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import API from "Common/UI/Utils/API/API";
import {
  DEFAULT_STATUS_PAGE_LANGUAGE,
  StatusPageLanguage,
  SUPPORTED_STATUS_PAGE_LANGUAGES,
} from "Common/Types/StatusPage/StatusPageLanguage";
import AdvancedPageSection from "Common/UI/Components/AdvancedPageSection/AdvancedPageSection";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { ModalWidth } from "Common/UI/Components/Modal/Modal";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import { DetailImageBackdrop } from "Common/UI/Components/Detail/DetailImageBackdrop";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import { Tab } from "Common/UI/Components/Tabs/Tab";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import FieldType from "Common/UI/Components/Types/FieldType";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageFooterLink from "Common/Models/DatabaseModels/StatusPageFooterLink";
import StatusPageHeaderLink, {
  STATUS_PAGE_NAVIGATION_PATH,
} from "Common/Models/DatabaseModels/StatusPageHeaderLink";
import StatusPageHistoryChartBarColorRule from "Common/Models/DatabaseModels/StatusPageHistoryChartBarColorRule";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { useInRouterContext, useLocation } from "react-router-dom";

/*
 * Status Pages -> a page -> Branding -> Branding: everything that makes the
 * status page look like yours, on one page.
 *
 * It used to be five screens (Essential Branding, Header, Footer, Overview
 * Page, Languages), and what people looked for was rarely where the names
 * said: the logo and cover image were on Header, the favicon on Essential
 * Branding, the history chart's colors on Overview Page. The cards are the
 * same cards, with the analytics names they had (the two language cards are
 * one card now, "Status Page > Languages"). First what nearly everyone
 * sets, in the order a visitor meets it: the logo and cover image, the
 * page's theme (light, dark, or as each visitor's device is set), the
 * header's links, the intro text at the top of the overview, and the
 * footer. Then, folded under More settings, what few people ever change:
 * the browser tab's title with the search engine description, the favicon,
 * the history chart's colors, the languages, and search engine indexing
 * (#9130 folded the first two, and named the descriptions by who reads
 * them: StatusPageBrandingCopy). The folded header lists every card, the
 * ones set as chips.
 *
 * The old screens' URLs forward here (Routes/StatusPagesRoutes.tsx). Custom
 * domains and custom HTML, CSS and JavaScript keep their own pages beside
 * this one in the menu. The overall uptime % and the statuses that count as
 * downtime were on Overview Page too; they are about what the page shows,
 * so they are on Settings.
 */

// The languages as every picker of them names them (StatusPageLanguageOptions).
const languageDropdownOptions: Array<DropdownOption> =
  STATUS_PAGE_LANGUAGE_OPTIONS;

const codeToLabel: Record<string, string> = Object.fromEntries(
  SUPPORTED_STATUS_PAGE_LANGUAGES.map((language: StatusPageLanguage) => {
    return [language.code, getStatusPageLanguageLabel(language)];
  }),
);

export const STATUS_PAGE_APPEARANCE_TABS_TEST_ID: string =
  "status-page-appearance-tabs";

const headerLinkMoreFields: FormFieldCollapsibleSection<StatusPageHeaderLink> =
  getAdvancedFormSection<StatusPageHeaderLink>();

const getAppearanceTabByName: (
  name: string,
) => StatusPageAppearanceTab | undefined = (
  name: string,
): StatusPageAppearanceTab | undefined => {
  return (
    Object.keys(
      STATUS_PAGE_APPEARANCE_TAB_NAMES,
    ) as Array<StatusPageAppearanceTab>
  ).find((tab: StatusPageAppearanceTab): boolean => {
    return STATUS_PAGE_APPEARANCE_TAB_NAMES[tab] === name;
  });
};

interface BrandingContentProps extends PageComponentProps {
  searchFromRouter?: string | undefined;
}

const StatusPageBrandingContent: FunctionComponent<BrandingContentProps> = (
  props: BrandingContentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const prepareHeaderLink: (
    item: StatusPageHeaderLink,
  ) => Promise<StatusPageHeaderLink> = (item: StatusPageHeaderLink) => {
    const path: string = item.navigationPath?.trim() || "";
    if (Boolean(path) === Boolean(item.link)) {
      throw new BadDataException(
        translator.translateText(
          translationKey("Enter one destination: a link or a navigation path."),
        )!,
      );
    }
    if (path && !STATUS_PAGE_NAVIGATION_PATH.test(path)) {
      throw new BadDataException(
        translator.translateText(
          translationKey(
            "Use a status page path such as /incidents?category=security.",
          ),
        )!,
      );
    }
    item.navigationPath = path || null!;
    item.link = item.link || null!;
    return Promise.resolve(item);
  };

  const rawTab: string | null =
    props.searchFromRouter !== undefined
      ? new URLSearchParams(props.searchFromRouter).get(
          STATUS_PAGE_APPEARANCE_TAB_QUERY_PARAM,
        )
      : Navigation.getQueryStringByName(STATUS_PAGE_APPEARANCE_TAB_QUERY_PARAM);
  const urlTab: StatusPageAppearanceTab = readStatusPageAppearanceTab(rawTab);

  const [externalTab, setExternalTab] = useState<
    StatusPageAppearanceTab | undefined
  >(undefined);
  const lastSearchRef: React.MutableRefObject<string | undefined> = useRef<
    string | undefined
  >(props.searchFromRouter);

  useEffect(() => {
    if (props.searchFromRouter !== lastSearchRef.current) {
      lastSearchRef.current = props.searchFromRouter;
      setExternalTab(urlTab);
    }
  }, [props.searchFromRouter, urlTab]);

  const [previewRefreshToken, setPreviewRefreshToken] = useState<number>(0);
  const headerLinksSignatureRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);
  const footerLinksSignatureRef: React.MutableRefObject<string | null> = useRef<
    string | null
  >(null);
  const barColorRulesSignatureRef: React.MutableRefObject<string | null> =
    useRef<string | null>(null);

  const bumpPreviewRefresh: () => void = useCallback((): void => {
    setPreviewRefreshToken((current: number): number => {
      return current + 1;
    });
  }, []);

  // What the cards under Advanced hold, as each one loads or saves it.
  const [advancedValues, setAdvancedValues] = useState<BrandingAdvancedValues>(
    {},
  );

  const rememberAdvanced: (values: BrandingAdvancedValues) => void = (
    values: BrandingAdvancedValues,
  ): void => {
    setAdvancedValues(
      (current: BrandingAdvancedValues): BrandingAdvancedValues => {
        return { ...current, ...values };
      },
    );
  };

  // The recommended bar color rules, offered while the page has none.
  const [barColorRulesReloads, setBarColorRulesReloads] = useState<number>(0);
  const [isAddingRecommendedRules, setIsAddingRecommendedRules] =
    useState<boolean>(false);
  const [addRecommendedRulesError, setAddRecommendedRulesError] =
    useState<string>("");

  const addRecommendedRules: () => Promise<void> = async (): Promise<void> => {
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (isAddingRecommendedRules || !projectId) {
      return;
    }

    setIsAddingRecommendedRules(true);
    setAddRecommendedRulesError("");

    try {
      await addRecommendedBarColorRules({
        statusPageId: modelId,
        projectId: projectId,
      });
    } catch (err) {
      setAddRecommendedRulesError(API.getFriendlyMessage(err));
    }

    // Reloaded either way: a refused add has taken back what it made.
    setBarColorRulesReloads((reloads: number): number => {
      return reloads + 1;
    });
    bumpPreviewRefresh();
    setIsAddingRecommendedRules(false);
  };

  const visualBrandingContent: ReactElement = (
    <Fragment>
      {/*
       * The logo and the cover image, at the top of the status page. The
       * favicon has its own card below; this card's old title named the
       * favicon too, and sent people looking for it here.
       */}
      <CardModelDetail<StatusPage>
        name="Status Page > Branding > Header Style"
        cardProps={{
          title: "Logo and Cover Image",
          description: StatusPageBrandingCopy.imagesDescription,
        }}
        isEditable={true}
        onSaveSuccess={bumpPreviewRefresh}
        editButtonText={"Edit Images"}
        editModalTitle={"Edit Images"}
        formSteps={[
          { title: "Logo", id: "logo" },
          { title: "Cover Image", id: "cover-image" },
        ]}
        formFields={[
          {
            field: {
              logoFile: true,
            },
            title: "Logo",
            stepId: "logo",
            fieldType: FormFieldSchemaType.ImageFile,
            required: false,
            placeholder: "Upload logo",
            description: StatusPageBrandingCopy.logoDescription,
            hideColumnDescription: true,
          },
          /*
           * A logo made for a dark background, shown instead of the logo
           * where the page is dark (its Theme). Optional: without it the
           * logo sits on a light backdrop there, and the emails always use
           * the logo.
           */
          {
            field: {
              darkThemeLogoFile: true,
            },
            title: "Dark Theme Logo",
            stepId: "logo",
            fieldType: FormFieldSchemaType.ImageFile,
            required: false,
            placeholder: "Upload logo for the dark theme",
            description: StatusPageBrandingCopy.darkThemeLogoDescription,
            hideColumnDescription: true,
          },
          {
            field: {
              logoAltText: true,
            },
            title: "Logo Alt Text",
            stepId: "logo",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            placeholder: "Logo of My Company",
            description:
              "Alternative text for the logo, read by screen readers. If left blank, the status page title is used.",
          },
          {
            field: {
              coverImageFile: true,
            },
            title: "Cover",
            stepId: "cover-image",
            // Its column's help ("Status Page Cover Image") only names it again.
            hideColumnDescription: true,
            fieldType: FormFieldSchemaType.ImageFile,
            required: false,
            placeholder: "Upload cover image",
          },
          {
            field: {
              coverImageAltText: true,
            },
            title: "Cover Image Alt Text",
            stepId: "cover-image",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            placeholder: "Description of the cover image",
            description:
              "Alternative text for the cover image, read by screen readers. Leave blank if the cover image is purely decorative.",
          },
        ]}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 1,
          modelType: StatusPage,
          id: "model-detail-status-page-logo-and-cover-image",
          fields: [
            {
              field: {
                logoFile: {
                  file: true,
                  fileType: true,
                },
              },
              fieldType: FieldType.ImageFile,
              title: "Logo",
              placeholder: "No logo uploaded.",
              /*
               * Each logo on the page it is made for, in both of the
               * dashboard's themes: a dark theme logo's light lettering
               * vanished on the card's white frame.
               */
              imageBackdrop: DetailImageBackdrop.Light,
            },
            {
              field: {
                darkThemeLogoFile: {
                  file: true,
                  fileType: true,
                },
              },
              fieldType: FieldType.ImageFile,
              title: "Dark Theme Logo",
              placeholder: StatusPageBrandingCopy.noDarkThemeLogo,
              imageBackdrop: DetailImageBackdrop.Dark,
            },
            {
              field: {
                logoAltText: true,
              },
              fieldType: FieldType.Text,
              title: "Logo Alt Text",
              placeholder: "Status page title is used.",
            },
            {
              field: {
                coverImageFile: {
                  file: true,
                  fileType: true,
                },
              },
              fieldType: FieldType.ImageFile,
              title: "Cover Image",
              placeholder: "No cover uploaded.",
            },
            {
              field: {
                coverImageAltText: true,
              },
              fieldType: FieldType.Text,
              title: "Cover Image Alt Text",
              placeholder: "Decorative (no alt text).",
            },
          ],
          modelId: modelId,
        }}
      />

      {/*
       * Light, dark, or as each visitor's device is set: picked once and
       * saved at once, right under the logo it is chosen with.
       */}
      <StatusPageThemeCard
        statusPageId={modelId}
        onThemeSaved={bumpPreviewRefresh}
      />

      <StatusPageVisualThemeCard
        statusPageId={modelId}
        onVisualThemeSaved={bumpPreviewRefresh}
      />

      <ModelTable<StatusPageHeaderLink>
        modelType={StatusPageHeaderLink}
        id="status-page-header-link"
        name="Status Page > Header Links"
        userPreferencesKey="status-page-header-link-table"
        saveFilterProps={{
          tableId: "status-page-header-links-table",
        }}
        isDeleteable={true}
        sortBy="order"
        sortOrder={SortOrder.Ascending}
        isCreateable={true}
        isEditable={true}
        isViewable={false}
        query={{
          statusPageId: modelId,
          projectId: ProjectUtil.getCurrentProjectId()!,
        }}
        enableDragAndDrop={true}
        dragDropIndexField="order"
        onBeforeCreate={(
          item: StatusPageHeaderLink,
        ): Promise<StatusPageHeaderLink> => {
          if (!props.currentProject || !props.currentProject._id) {
            throw new BadDataException("Project ID cannot be null");
          }
          item.statusPageId = modelId;
          item.projectId = new ObjectID(props.currentProject._id);
          return prepareHeaderLink(item);
        }}
        onBeforeUpdate={prepareHeaderLink}
        onCreateSuccess={(
          item: StatusPageHeaderLink,
        ): Promise<StatusPageHeaderLink> => {
          bumpPreviewRefresh();
          return Promise.resolve(item);
        }}
        onFetchSuccess={(links: Array<StatusPageHeaderLink>): void => {
          const signature: string = links
            .map((link: StatusPageHeaderLink): string => {
              return `${link._id || ""}:${link.title || ""}:${link.order ?? ""}:${link.link || ""}:${link.navigationPath || ""}:${link.isHidden || false}`;
            })
            .join("|");
          if (
            headerLinksSignatureRef.current !== null &&
            headerLinksSignatureRef.current !== signature
          ) {
            bumpPreviewRefresh();
          }
          headerLinksSignatureRef.current = signature;
        }}
        singularName={StatusPageBrandingCopy.headerLink}
        pluralName={StatusPageBrandingCopy.headerLinks}
        createVerb="Add"
        cardProps={{
          title: "Header Links",
          description: StatusPageBrandingCopy.headerLinksDescription,
        }}
        formFields={[
          {
            field: {
              title: true,
            },
            title: "Title",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            /*
             * The words visitors click, by example: "Title of this
             * resource", the column's help, said less.
             */
            placeholder: StatusPageBrandingCopy.headerLinkTitlePlaceholder,
            hideColumnDescription: true,
          },
          {
            field: {
              link: true,
            },
            title: "Link",
            fieldType: FormFieldSchemaType.URL,
            placeholder: "https://link.com",
            // "URL to a website or any other resource" says no more.
            hideColumnDescription: true,
            disableSpellCheck: true,
          },
          {
            field: { navigationPath: true },
            collapsibleSection: headerLinkMoreFields,
            title: "Navigation Path",
            fieldType: FormFieldSchemaType.Text,
            placeholder: "/incidents?category=security",
            description:
              "To add a tab, enter /incidents, /announcements, or /scheduled-events. Leave Link empty.",
            hideColumnDescription: true,
            disableSpellCheck: true,
          },
          {
            field: { isHidden: true },
            collapsibleSection: headerLinkMoreFields,
            title: "Hidden",
            fieldType: FormFieldSchemaType.Toggle,
            hideColumnDescription: true,
          },
        ]}
        showRefreshButton={true}
        viewPageRoute={Navigation.getCurrentRoute()}
        filters={[
          {
            field: {
              title: true,
            },
            title: "Title",
            type: FieldType.Text,
          },
          {
            field: {
              link: true,
            },
            title: "Link",
            type: FieldType.URL,
          },
        ]}
        columns={[
          {
            field: {
              title: true,
            },
            title: "Title",
            type: FieldType.Text,
          },
          {
            field: {
              link: true,
            },
            title: "Link",
            type: FieldType.URL,
            hideOnMobile: true,
          },
          {
            field: { navigationPath: true },
            title: "Navigation Path",
            type: FieldType.Text,
          },
          {
            field: { isHidden: true },
            title: "Hidden",
            type: FieldType.Boolean,
          },
        ]}
      />

      {/*
       * The intro text: the first thing visitors read on the status page's
       * overview, above the announcements, the overall status and the
       * resources. It was "Overview Page Description", one of three
       * descriptions a status page had (#9130).
       */}
      <CardModelDetail<StatusPage>
        name="Status Page > Branding > Overview Page"
        cardProps={{
          title: StatusPageBrandingCopy.overviewDescriptionTitle,
          description: StatusPageBrandingCopy.overviewDescriptionDescription,
        }}
        createEditModalWidth={ModalWidth.Large}
        isEditable={true}
        onSaveSuccess={bumpPreviewRefresh}
        editButtonText={StatusPageBrandingCopy.overviewDescriptionEditButton}
        editModalTitle={StatusPageBrandingCopy.overviewDescriptionEditButton}
        formFields={[
          {
            field: {
              overviewPageDescription: true,
            },
            title: "Intro Text",
            fieldType: FormFieldSchemaType.Markdown,
            required: false,
            description: StatusPageBrandingCopy.introTextFieldDescription,
            hideColumnDescription: true,
          },
        ]}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 1,
          modelType: StatusPage,
          id: "overview-page-description",
          fields: [
            {
              field: {
                overviewPageDescription: true,
              },
              fieldType: FieldType.Markdown,
              title: "Intro Text",
              placeholder: StatusPageBrandingCopy.introTextEmpty,
            },
          ],
          modelId: modelId,
        }}
      />

      {/* The footer: the copyright line, then the footer's links. */}
      <CardModelDetail<StatusPage>
        name="Status Page > Branding > Copyright"
        cardProps={{
          title: "Copyright Info",
          description: StatusPageBrandingCopy.copyrightDescription,
        }}
        isEditable={true}
        onSaveSuccess={bumpPreviewRefresh}
        editButtonText={"Edit Copyright"}
        editModalTitle={"Edit Copyright"}
        formFields={[
          {
            field: {
              copyrightText: true,
            },
            title: "Copyright Info",
            // Its column's help ("Copyright Text") only names it again.
            hideColumnDescription: true,
            fieldType: FormFieldSchemaType.Text,
            required: false,
            placeholder: "Acme, Inc.",
          },
        ]}
        modelDetailProps={{
          showDetailsInNumberOfColumns: 1,
          modelType: StatusPage,
          id: "model-detail-status-page-copyright",
          fields: [
            {
              field: {
                copyrightText: true,
              },
              fieldType: FieldType.Text,
              title: "Copyright Info",
            },
          ],
          modelId: modelId,
        }}
      />

      <ModelTable<StatusPageFooterLink>
        modelType={StatusPageFooterLink}
        id="status-page-Footer-link"
        isDeleteable={true}
        name="Status Page > Footer Links"
        userPreferencesKey="status-page-footer-link-table"
        saveFilterProps={{
          tableId: "status-page-footer-links-table",
        }}
        sortBy="order"
        sortOrder={SortOrder.Ascending}
        isCreateable={true}
        isViewable={false}
        isEditable={true}
        query={{
          statusPageId: modelId,
          projectId: ProjectUtil.getCurrentProjectId()!,
        }}
        enableDragAndDrop={true}
        dragDropIndexField="order"
        onBeforeCreate={(
          item: StatusPageFooterLink,
        ): Promise<StatusPageFooterLink> => {
          if (!props.currentProject || !props.currentProject._id) {
            throw new BadDataException("Project ID cannot be null");
          }
          item.statusPageId = modelId;
          item.projectId = new ObjectID(props.currentProject._id);
          return Promise.resolve(item);
        }}
        onCreateSuccess={(
          item: StatusPageFooterLink,
        ): Promise<StatusPageFooterLink> => {
          bumpPreviewRefresh();
          return Promise.resolve(item);
        }}
        onFetchSuccess={(links: Array<StatusPageFooterLink>): void => {
          const signature: string = links
            .map((link: StatusPageFooterLink): string => {
              return `${link._id || ""}:${link.title || ""}:${link.order ?? ""}`;
            })
            .join("|");
          if (
            footerLinksSignatureRef.current !== null &&
            footerLinksSignatureRef.current !== signature
          ) {
            bumpPreviewRefresh();
          }
          footerLinksSignatureRef.current = signature;
        }}
        singularName={StatusPageBrandingCopy.footerLink}
        pluralName={StatusPageBrandingCopy.footerLinks}
        createVerb="Add"
        cardProps={{
          title: "Footer Links",
          description: StatusPageBrandingCopy.footerLinksDescription,
        }}
        formFields={[
          {
            field: {
              title: true,
            },
            title: "Title",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            /*
             * The words visitors click, by example: "Title of this
             * resource", the column's help, said less.
             */
            placeholder: StatusPageBrandingCopy.footerLinkTitlePlaceholder,
            hideColumnDescription: true,
          },
          {
            field: {
              link: true,
            },
            title: "Link",
            fieldType: FormFieldSchemaType.URL,
            required: true,
            placeholder: "https://link.com",
            // "URL to a website or any other resource" says no more.
            hideColumnDescription: true,
            disableSpellCheck: true,
          },
        ]}
        showRefreshButton={true}
        viewPageRoute={Navigation.getCurrentRoute()}
        filters={[
          {
            field: {
              title: true,
            },
            title: "Title",
            type: FieldType.Text,
          },
          {
            field: {
              link: true,
            },
            title: "Link",
            type: FieldType.URL,
          },
        ]}
        columns={[
          {
            field: {
              title: true,
            },
            title: "Title",
            type: FieldType.Text,
          },
          {
            field: {
              link: true,
            },
            title: "Link",
            type: FieldType.URL,
            hideOnMobile: true,
          },
        ]}
      />

      {/*
       * What few people change, folded: the browser tab's title and icon,
       * the search engine description, the history chart's colors, the
       * languages, and whether search engines may list the page. Each card
       * reports what it holds as it loads or saves, so the folded section
       * draws a card as a chip when it differs from a new page's.
       */}
      <AdvancedPageSection
        description={StatusPageBrandingCopy.advancedDescription}
        items={getBrandingAdvancedItems(advancedValues)}
        dataTestId={BRANDING_ADVANCED_SECTION_TEST_ID}
      >
        {/*
         * What the browser tab and search engines show - not what visitors
         * read on the page, which is the Intro Text above - and the tab's
         * icon: set once, if ever, so folded (#9130).
         */}
        <CardModelDetail<StatusPage>
          name="Status Page > Branding > Title and Description"
          cardProps={{
            title: StatusPageBrandingCopy.titleCardTitle,
            description: StatusPageBrandingCopy.titleDescription,
          }}
          editButtonText={"Edit"}
          /*
           * The dialog says what the two are for, as the card does, so its
           * fields need no help of their own: "Title of your Status Page.
           * This is used for SEO." said less, in a word few people know.
           */
          editModalTitle={StatusPageBrandingCopy.titleEditTitle}
          editModalDescription={StatusPageBrandingCopy.titleDescription}
          isEditable={true}
          onSaveSuccess={bumpPreviewRefresh}
          formFields={[
            {
              field: {
                pageTitle: true,
              },
              title: "Page Title",
              fieldType: FormFieldSchemaType.Text,
              required: false,
              placeholder: StatusPageBrandingCopy.pageTitlePlaceholder,
              hideColumnDescription: true,
            },
            {
              field: {
                pageDescription: true,
              },
              title: "Search Engine Description",
              fieldType: FormFieldSchemaType.LongText,
              required: false,
              placeholder: StatusPageBrandingCopy.pageDescriptionPlaceholder,
              hideColumnDescription: true,
            },
          ]}
          modelDetailProps={{
            showDetailsInNumberOfColumns: 1,
            modelType: StatusPage,
            id: "model-detail-status-page-title-and-description",
            onItemLoaded: (item: StatusPage): void => {
              rememberAdvanced({
                browserTabTitle: item.pageTitle,
                searchEngineDescription: item.pageDescription,
              });
            },
            fields: [
              {
                field: {
                  pageTitle: true,
                },
                fieldType: FieldType.Text,
                title: "Page Title",
                // Without one, the page goes by its name (#7467).
                placeholder: StatusPageBrandingCopy.pageTitleEmpty,
              },
              {
                field: {
                  pageDescription: true,
                },
                fieldType: FieldType.Text,
                title: "Search Engine Description",
              },
            ],
            modelId: modelId,
          }}
        />

        <CardModelDetail<StatusPage>
          name="Status Page > Branding > Favicon"
          cardProps={{
            title: StatusPageBrandingCopy.faviconTitle,
            description: StatusPageBrandingCopy.faviconDescription,
          }}
          isEditable={true}
          onSaveSuccess={bumpPreviewRefresh}
          editButtonText={"Edit Favicon"}
          editModalTitle={"Edit Favicon"}
          formFields={[
            {
              field: {
                faviconFile: true,
              },
              title: "Favicon",
              // Its column's help ("Status Page Favicon") only names it again.
              hideColumnDescription: true,
              fieldType: FormFieldSchemaType.ImageFile,
              required: false,
              placeholder: "Upload Favicon.",
            },
          ]}
          modelDetailProps={{
            showDetailsInNumberOfColumns: 1,
            modelType: StatusPage,
            id: "model-detail-status-page-favicon",
            onItemLoaded: (item: StatusPage): void => {
              rememberAdvanced({ hasFavicon: Boolean(item.faviconFile) });
            },
            fields: [
              {
                field: {
                  faviconFile: {
                    file: true,
                    fileType: true,
                  },
                },
                fieldType: FieldType.ImageFile,
                title: "Favicon",
                placeholder: "No favicon uploaded.",
              },
            ],
            modelId: modelId,
          }}
        />

        <CardModelDetail<StatusPage>
          name="Status Page > Branding > Default Bar Color"
          cardProps={{
            title: StatusPageBrandingCopy.defaultBarColorTitle,
            description: StatusPageBrandingCopy.defaultBarColorDescription,
          }}
          isEditable={true}
          onSaveSuccess={bumpPreviewRefresh}
          editButtonText={"Edit Default Bar Color"}
          editModalTitle={"Edit Default Bar Color"}
          formFields={[
            {
              field: {
                defaultBarColor: true,
              },
              title: "Default Bar Color",
              fieldType: FormFieldSchemaType.Color,
              required: true,
            },
          ]}
          modelDetailProps={{
            showDetailsInNumberOfColumns: 1,
            modelType: StatusPage,
            /*
             * Not "default-bar-color": that is its card's place in More
             * settings, after its title, which a link lands on.
             */
            id: "default-bar-color-detail",
            onItemLoaded: (item: StatusPage): void => {
              rememberAdvanced({ defaultBarColor: item.defaultBarColor });
            },
            fields: [
              {
                field: {
                  defaultBarColor: true,
                },
                fieldType: FieldType.Color,
                title: "Default Bar Color",
                placeholder: "No color set.",
              },
            ],
            modelId: modelId,
          }}
        />

        <ModelTable<StatusPageHistoryChartBarColorRule>
          modelType={StatusPageHistoryChartBarColorRule}
          id={`status-page-history-chart-bar-color-rules`}
          isDeleteable={true}
          name="Status Page > Branding > History Chart Bar Color Rules"
          userPreferencesKey="status-page-history-chart-bar-color-rules"
          sortBy="order"
          showViewIdButton={true}
          sortOrder={SortOrder.Ascending}
          isCreateable={true}
          isViewable={false}
          isEditable={true}
          query={{
            statusPageId: modelId,
            projectId: ProjectUtil.getCurrentProjectId()!,
          }}
          enableDragAndDrop={true}
          dragDropIndexField="order"
          singularName="Rule"
          pluralName="Rules"
          refreshToggle={
            barColorRulesReloads > 0 ? String(barColorRulesReloads) : undefined
          }
          onFetchSuccess={(
            rules: Array<StatusPageHistoryChartBarColorRule>,
            totalCount: number,
          ): void => {
            rememberAdvanced({
              barColorRuleCount: totalCount,
              barColorRules: rules,
            });
            const signature: string = rules
              .map((rule: StatusPageHistoryChartBarColorRule): string => {
                return `${rule._id || ""}:${rule.uptimePercentGreaterThanOrEqualTo ?? ""}:${rule.barColor?.toString() || ""}:${rule.order ?? ""}`;
              })
              .join("|");
            if (
              barColorRulesSignatureRef.current !== null &&
              barColorRulesSignatureRef.current !== signature
            ) {
              bumpPreviewRefresh();
            }
            barColorRulesSignatureRef.current = signature;
          }}
          topContent={
            addRecommendedRulesError ? (
              <Alert
                type={AlertType.DANGER}
                title={addRecommendedRulesError}
                className="mb-4"
              />
            ) : undefined
          }
          onBeforeCreate={(
            item: StatusPageHistoryChartBarColorRule,
          ): Promise<StatusPageHistoryChartBarColorRule> => {
            if (!props.currentProject || !props.currentProject._id) {
              throw new BadDataException("Project ID cannot be null");
            }

            item.statusPageId = modelId;
            item.projectId = new ObjectID(props.currentProject._id);

            return Promise.resolve(item);
          }}
          cardProps={{
            title: StatusPageBrandingCopy.barColorRulesTitle,
            description: StatusPageBrandingCopy.barColorRulesDescription,
          }}
          emptyState={{
            title: StatusPageBrandingCopy.barColorRulesEmptyTitle,
            description: StatusPageBrandingCopy.barColorRulesEmptyDescription,
            actions: [
              {
                title: StatusPageBrandingCopy.useRecommendedRules,
                icon: IconProp.Swatch,
                isLoading: isAddingRecommendedRules,
                onClick: (): void => {
                  void addRecommendedRules();
                },
                dataTestId: USE_RECOMMENDED_RULES_EMPTY_STATE_TEST_ID,
              },
            ],
          }}
          formFields={[
            {
              field: {
                uptimePercentGreaterThanOrEqualTo: true,
              },
              title: "When uptime % is greater than or equal to",
              description:
                "This rule will be applied when uptime is greater than or equal to this value.",
              fieldType: FormFieldSchemaType.Number,
              validation: {
                minValue: 0,
                maxValue: 100,
              },
              required: true,
              placeholder: "90",
            },
            {
              field: {
                barColor: true,
              },
              title: "Then, use this bar color",
              fieldType: FormFieldSchemaType.Color,
              required: true,
              placeholder: "No color set",
            },
          ]}
          showRefreshButton={true}
          viewPageRoute={Navigation.getCurrentRoute()}
          filters={[]}
          columns={[
            {
              field: {
                uptimePercentGreaterThanOrEqualTo: true,
              },
              title: "When Uptime Percent >=",
              type: FieldType.Percent,
              /*
               * As the preview below names the rule: 99.9306%, not the
               * 99.93055555555556 a Terraform configuration's
               * 100 * (1 - 1 / 1440) is kept as. Edit shows every digit,
               * and Export CSV writes what the table shows.
               */
              getElement: (
                rule: StatusPageHistoryChartBarColorRule,
              ): ReactElement => {
                return <span>{formatRuleUptimePercent(rule)}</span>;
              },
              getExportValue: (
                rule: StatusPageHistoryChartBarColorRule,
              ): string => {
                return formatRuleUptimePercent(rule);
              },
            },
            {
              field: {
                barColor: true,
              },
              title: "Then, Bar Color is",
              type: FieldType.Color,
            },
          ]}
        />

        {/*
         * What the two cards above make of a day, as most people and as
         * people with red-green color blindness see it (issue #486).
         */}
        <HistoryChartBarColorPreview
          projectId={ProjectUtil.getCurrentProjectId()}
          rules={advancedValues.barColorRules || null}
          fallbackColor={advancedValues.defaultBarColor}
          onUseRecommendedRules={(): void => {
            void addRecommendedRules();
          }}
          isAddingRecommendedRules={isAddingRecommendedRules}
        />

        {/*
         * Which language a first-time visitor gets, and which ones the
         * footer's switcher offers: one question about the page's
         * languages, so one card and one dialog (they were two of each).
         */}
        <CardModelDetail<StatusPage>
          name="Status Page > Languages"
          cardProps={{
            title: StatusPageBrandingCopy.languagesTitle,
            description: StatusPageBrandingCopy.languagesDescription,
          }}
          editButtonText={StatusPageBrandingCopy.languagesEditButton}
          editModalTitle={StatusPageBrandingCopy.languagesEditButton}
          isEditable={true}
          onSaveSuccess={bumpPreviewRefresh}
          formFields={[
            {
              field: {
                defaultLanguage: true,
              },
              title: "Default Language",
              description:
                "The language that first-time visitors see. Visitors can always switch languages from the footer.",
              fieldType: FormFieldSchemaType.Dropdown,
              dropdownOptions: languageDropdownOptions,
              required: true,
              defaultValue: DEFAULT_STATUS_PAGE_LANGUAGE,
            },
            {
              field: {
                enabledLanguages: true,
              },
              title: "Enabled Languages",
              description:
                "Leave empty to offer every supported language to visitors.",
              fieldType: FormFieldSchemaType.MultiSelectDropdown,
              dropdownOptions: languageDropdownOptions,
              required: false,
              placeholder: "All languages",
            },
          ]}
          modelDetailProps={{
            showDetailsInNumberOfColumns: 1,
            modelType: StatusPage,
            id: "model-detail-status-page-languages",
            onItemLoaded: (item: StatusPage): void => {
              rememberAdvanced({
                defaultLanguage: item.defaultLanguage,
                enabledLanguages: item.enabledLanguages,
              });
            },
            fields: [
              {
                field: {
                  defaultLanguage: true,
                },
                fieldType: FieldType.Text,
                title: "Default Language",
                placeholder: codeToLabel[
                  DEFAULT_STATUS_PAGE_LANGUAGE
                ] as string,
                getElement: (item: StatusPage): ReactElement => {
                  const code: string =
                    item.defaultLanguage || DEFAULT_STATUS_PAGE_LANGUAGE;
                  return <span>{codeToLabel[code] || code}</span>;
                },
              },
              {
                field: {
                  enabledLanguages: true,
                },
                fieldType: FieldType.Text,
                title: "Enabled Languages",
                placeholder: "All supported languages",
                getElement: (item: StatusPage): ReactElement => {
                  const enabled: Array<string> | undefined =
                    item.enabledLanguages;
                  if (!enabled || enabled.length === 0) {
                    return (
                      <span>
                        {translator.translateText("All supported languages")}
                      </span>
                    );
                  }
                  const labels: Array<string> = enabled.map((code: string) => {
                    return codeToLabel[code] || code;
                  });
                  return <span>{labels.join(", ")}</span>;
                },
              },
            ],
            modelId: modelId,
          }}
        />

        <SearchEngineIndexingCard
          statusPageId={modelId}
          onChange={(isOn: boolean): void => {
            rememberAdvanced({ enableSearchEngineIndexing: isOn });
          }}
        />
      </AdvancedPageSection>
    </Fragment>
  );

  const tabs: Array<Tab> = [
    {
      name: STATUS_PAGE_APPEARANCE_TAB_NAMES[
        StatusPageAppearanceTab.VisualBranding
      ],
      children: (
        <div key={StatusPageAppearanceTab.VisualBranding}>
          {visualBrandingContent}
        </div>
      ),
    },
    {
      name: STATUS_PAGE_APPEARANCE_TAB_NAMES[
        StatusPageAppearanceTab.CustomCode
      ],
      children: (
        <StatusPageCustomCode
          key={StatusPageAppearanceTab.CustomCode}
          {...props}
          onCodeSaved={bumpPreviewRefresh}
        />
      ),
    },
  ];

  return (
    <div className="grid grid-cols-1 gap-6 xl:grid-cols-12">
      <div
        className="min-w-0 xl:col-span-6"
        data-testid={STATUS_PAGE_APPEARANCE_TABS_TEST_ID}
      >
        <Tabs
          label="Appearance"
          tabs={tabs}
          initialTabName={STATUS_PAGE_APPEARANCE_TAB_NAMES[urlTab]}
          selectedTabName={
            externalTab
              ? STATUS_PAGE_APPEARANCE_TAB_NAMES[externalTab]
              : undefined
          }
          onTabChange={(tab: Tab): void => {
            const nextTab: StatusPageAppearanceTab | undefined =
              getAppearanceTabByName(tab.name);

            if (!nextTab) {
              return;
            }

            Navigation.setQueryString({
              [STATUS_PAGE_APPEARANCE_TAB_QUERY_PARAM]:
                nextTab === StatusPageAppearanceTab.VisualBranding
                  ? null
                  : nextTab,
            });
          }}
        />
      </div>

      <div className="min-w-0 xl:col-span-6">
        <StatusPageLivePreview
          statusPageId={modelId}
          refreshToken={previewRefreshToken}
          onRefreshClick={bumpPreviewRefresh}
        />
      </div>
    </div>
  );
};

const StatusPageBrandingWithRouter: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const location: { search: string } = useLocation();

  return (
    <StatusPageBrandingContent {...props} searchFromRouter={location.search} />
  );
};

const StatusPageBranding: FunctionComponent<PageComponentProps> = (
  props: PageComponentProps,
): ReactElement => {
  const isInRouter: boolean = useInRouterContext();

  if (isInRouter) {
    return <StatusPageBrandingWithRouter {...props} />;
  }

  return <StatusPageBrandingContent {...props} />;
};

export default StatusPageBranding;
