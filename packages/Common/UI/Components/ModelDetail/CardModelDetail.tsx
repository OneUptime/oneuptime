import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
  PermissionGateOptions,
} from "../../Utils/PermissionGate";
import { useRecordGateOptions } from "../../Utils/PrivateRecordScope";
import Navigation from "../../Utils/Navigation";
import { openDocumentationLink } from "../../Utils/DocsLinkEvents";
import { ButtonStyleType } from "../Button/Button";
import Card, {
  CardButtonSchema,
  CardVariant,
  ComponentProps as CardProps,
} from "../Card/Card";
import CardMoreMenu from "../Card/CardMoreMenu";
import {
  CARD_RULED_BODY_CLASS_NAME,
  useIsCardSection,
} from "../Card/CardSurface";
import MoreMenuItem from "../MoreMenu/MoreMenuItem";
import DetailField from "../Detail/Field";
import { FormType, ModelFormOnBeforeUpdate } from "../Forms/ModelForm";
import FormField from "../Forms/Types/Field";
import Fields from "../Forms/Types/Fields";
import { FormStep } from "../Forms/Types/FormStep";
import { ModalWidth } from "../Modal/Modal";
import ModelFormModal from "../ModelFormModal/ModelFormModal";
import { announceModelHeaderChanged } from "../Page/ModelHeaderEvents";
import InlineEditableField, {
  isFieldEligibleForInlineEdit,
} from "./InlineEditableField";
import ModelDetail, { ComponentProps as ModeDetailProps } from "./ModelDetail";
import User from "../../Utils/User";
import { HeldPermissions } from "../../../Types/HeldPermissions";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IconProp from "../../../Types/Icon/IconProp";
import ObjectID from "../../../Types/ObjectID";
import RuleCriteriaSubject from "../../../Types/Rules/RuleCriteriaSubject";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import {
  translateNamedAction,
  Translator,
} from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import Toast, { CHANGES_SAVED } from "../../Utils/Toast";
import React, {
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";

export interface ComponentProps<TBaseModel extends BaseModel> {
  cardProps: CardProps;
  modelDetailProps: ModeDetailProps<TBaseModel>;
  isEditable?: undefined | boolean;
  onSaveSuccess?: undefined | ((item: TBaseModel) => void);
  /*
   * A save says "Changes saved" in the corner (Toast, #9120). Leave it out
   * where the page says so itself, in its own words.
   */
  hideSaveToast?: undefined | boolean;
  editButtonText?: undefined | string;
  /*
   * The edit button's icon: a pencil by default. A card whose button adds
   * what is not there yet ("Add AI context") draws a plus, as every other
   * Add in the product does.
   */
  editButtonIcon?: undefined | IconProp;
  /*
   * The edit dialog's title and the line under it. The title defaults to
   * "Edit <model>", which says "Edit Project" on a card that edits a few of
   * the project's settings: such a card names what it edits instead.
   */
  editModalTitle?: undefined | string;
  editModalDescription?: undefined | string;
  formSteps?: undefined | Array<FormStep<TBaseModel>>;
  formFields?: undefined | Fields<TBaseModel>;
  /*
   * Called with the model the Edit dialog is about to save, the misc data
   * and every value the form holds (ModelForm's onBeforeUpdate): what it
   * returns is what is saved. The incident's Affected Resources card leaves
   * out a monitor status when no monitor is left to put in it.
   */
  onBeforeUpdate?: ModelFormOnBeforeUpdate<TBaseModel> | undefined;
  /*
   * The record the Edit form fetched, before the form opens on it - for a
   * form with a field that is no column of the record (ModelForm's
   * onItemFetched): a rule's owning teams.
   */
  onEditFormItemFetched?:
    | ((item: TBaseModel) => Promise<TBaseModel>)
    | undefined;
  /*
   * What locks this record's Edit beyond the permissions of its kind, once
   * those allow it: a rule teams own, changed only with the permissions of
   * the teams that own it (RuleView, PermissionGate.checkTeamOwnedRule).
   * Refused with a reason, Edit stays, locked, with the reason as its
   * tooltip; refused with none - still reading who owns it - Edit is held
   * back, as it is while the permission snapshot loads.
   */
  editLock?: PermissionGateResult | undefined;
  /*
   * Opens the Edit dialog once, as the card is first drawn, as if Edit had
   * been pressed - and only when it could be. For a link that came to set
   * this card's record up: Server Setup's "Set up email" lands in the mail
   * server's form, not on a page of four cards to choose from (#7460).
   */
  startsEditing?: boolean | undefined;
  className?: string | undefined;
  name: string;
  modelAPI?: typeof ModelAPI | undefined;
  createEditModalWidth?: ModalWidth | undefined;
  refresher?: boolean;
  createOrUpdateApiUrl?: URL | undefined;
  documentationLink?: Route | URL | undefined;
  videoLink?: Route | URL | undefined;
  onBeforeEdit?: (() => boolean) | undefined;
  /*
   * What one record is called here, where the page calls it otherwise than
   * its model does: "Edit Cloud Environment Owner Rule" on App Platforms,
   * where the model says Cloud Resource Owner Rule. Defaults to the model's.
   */
  singularName?: string | undefined;
  /*
   * The records a rule's conditions are about, for a rule's edit form on a
   * page that names them itself (ModelForm ruleCriteriaSubject).
   */
  ruleCriteriaSubject?: RuleCriteriaSubject | undefined;
  /*
   * Card framing: "card" (default bordered card box) or "section" (lightweight
   * hairline divider without a heavy outer card box, for grouping multiple
   * detail sections cleanly on settings pages).
   */
  variant?: CardVariant | undefined;
  /*
   * Opt-in inline click-to-edit on eligible scalar/text/dropdown fields in the
   * detail view (with inline Save / Cancel and Toast feedback), keeping the
   * full Edit modal available in the header as a fallback.
   */
  enableInlineEdit?: boolean | undefined;
  // Optional extra content drawn inside the card under the detail fields.
  children?: ReactElement | undefined;
}

/*
 * The fields' box on a page: a rule across the card under its header, and
 * the fields padded as the card is, so their left edge is the title's at
 * every width. It is the ruled body a switch card has (CardSurface), so a
 * detail card and a switch card on one page draw their rules alike.
 *
 * It used to pull itself out by 24px on every side whatever the card's
 * padding, and pad its fields 16px: on a phone, where a card is padded
 * 20px, the rule ran 4px past the card's edges and the fields sat 8px left
 * of the title.
 */
export const CARD_MODEL_DETAIL_BODY_CLASS_NAME: string = `${CARD_RULED_BODY_CLASS_NAME} px-5 py-5 md:px-6`;

/*
 * In a section of a card: no rule and no box of their own, and a little more
 * room under the header than a card's body has, which the rule gave.
 */
export const CARD_MODEL_DETAIL_SECTION_BODY_CLASS_NAME: string = "pt-2";

/*
 * In a card with no header of its own (Card's isHeaderHidden): no rule
 * either, as there is nothing above the fields to part them from. Drawn
 * along the card's own top edge it ran straight past its rounded corners.
 * The fields keep the same 20px above and below them.
 */
export const CARD_MODEL_DETAIL_HEADERLESS_BODY_CLASS_NAME: string =
  "-mb-1 pt-5";

// The two refreshers a page can hand the card, as the card last saw them.
interface PageRefreshers {
  card: boolean | undefined;
  detail: boolean | number | undefined;
}

const CardModelDetail: <TBaseModel extends BaseModel>(
  props: ComponentProps<TBaseModel>,
) => ReactElement = <TBaseModel extends BaseModel>(
  props: ComponentProps<TBaseModel>,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isCardSection: boolean = useIsCardSection();
  const cardVariant: CardVariant | undefined =
    props.variant ?? props.cardProps.variant;
  const isSectionLayout: boolean = isCardSection || cardVariant === "section";
  const bodyClassName: string = isSectionLayout
    ? CARD_MODEL_DETAIL_SECTION_BODY_CLASS_NAME
    : props.cardProps.isHeaderHidden
      ? CARD_MODEL_DETAIL_HEADERLESS_BODY_CLASS_NAME
      : CARD_MODEL_DETAIL_BODY_CLASS_NAME;
  const [showModel, setShowModal] = useState<boolean>(false);
  const [inlineEditingFieldKey, setInlineEditingFieldKey] = useState<
    string | null
  >(null);
  const [item, setItem] = useState<TBaseModel | null>(null);
  const model: TBaseModel = new props.modelDetailProps.modelType();

  /*
   * On a private incident, alert or episode's page, what the reader holds
   * on it: the record's Edit is offered only when a team of theirs that owns
   * it may change it (PrivateRecordScope).
   */
  const privateRecordOptions: PermissionGateOptions | undefined =
    useRecordGateOptions(model, props.modelDetailProps.modelId);
  const singularName: string =
    props.singularName?.trim() || model.singularName || "";
  const editTitle: string = translateNamedAction(translator, {
    template: "Edit {{itemName}}",
    itemName: singularName,
  });

  const onBeforeEditRef: React.MutableRefObject<(() => boolean) | undefined> =
    useRef<(() => boolean) | undefined>(props.onBeforeEdit);
  useEffect(() => {
    onBeforeEditRef.current = props.onBeforeEdit;
  }, [props.onBeforeEdit]);

  /*
   * The card reads its record again for three reasons: the page's refresher
   * prop changed, a refresher the page put in modelDetailProps instead
   * changed, or the card's own Edit dialog saved. Each adds one to this
   * count, and the count is ModelDetail's refresher - handed over after the
   * page's modelDetailProps, so nothing the page passes can stand in for it.
   *
   * modelDetailProps used to be spread over the card's refresher. A page
   * that refreshed its cards through modelDetailProps - the Admin
   * Dashboard's project Subscription page did - therefore swapped the
   * card's refresher for its own, and a save flipped a refresher ModelDetail
   * never saw: the dialog closed and the card kept the old value until the
   * page was reloaded (issue #6766, the Active Monitors card's limit).
   *
   * A count rather than a flipped boolean: two reasons that land in one
   * render - a save, and the page's refresher changing as it does - would
   * flip it back where it was, and ModelDetail would read nothing. Counted
   * from the value React holds, never one a callback captured earlier, so a
   * save that finishes after the page refreshed still makes a change.
   */
  const [readAgainCount, setReadAgainCount] = useState<number>(0);

  /*
   * The record the Edit dialog updates. Prefer the id the caller already
   * handed us. Deriving it purely from the loaded item meant that opening the
   * modal before (or without) a successful detail fetch produced an Update
   * form with no id: ModelForm silently skipped its fetch, rendered defaults,
   * and BasicForm coerced every untouched Toggle to false - so saving quietly
   * wrote blank values over the real record.
   */
  const editedModelId: ObjectID | undefined =
    props.modelDetailProps.modelId || item?.id || undefined;

  type ReadAgainFunction = () => void;

  const readAgain: ReadAgainFunction = (): void => {
    setReadAgainCount((count: number) => {
      return count + 1;
    });
  };

  /*
   * Only a real change to either page refresher reads again. Reading on
   * mount as well handed ModelDetail a second refresher value right after
   * its first render, so every card sent two getItem requests on page load.
   * Comparing against the last seen values, rather than skipping the first
   * run, also holds when StrictMode re-runs effects on mount; and a page
   * that changes both at once - the same state passed to each, as the
   * Subscription page did - is one change, so one read.
   */
  const lastPageRefreshersRef: React.MutableRefObject<PageRefreshers> =
    useRef<PageRefreshers>({
      card: props.refresher,
      detail: props.modelDetailProps.refresher,
    });

  useEffect(() => {
    const lastSeen: PageRefreshers = lastPageRefreshersRef.current;

    if (
      lastSeen.card === props.refresher &&
      lastSeen.detail === props.modelDetailProps.refresher
    ) {
      return;
    }

    lastPageRefreshersRef.current = {
      card: props.refresher,
      detail: props.modelDetailProps.refresher,
    };

    readAgain();
  }, [props.refresher, props.modelDetailProps.refresher]);

  /*
   * The header's actions: Edit, then the page's buttons, then a ⋯ holding
   * the way to read more - the documentation, a demo - as a table's header
   * keeps them ("as few buttons as possible visible"). Those two were
   * buttons of their own before Edit, drawn in an outline style that has
   * no border, so they read as stray text in the header.
   *
   * Worked out while rendering rather than kept in state, so a page button
   * that comes and goes - Apply Template on the postmortem, shown once the
   * project's templates have loaded and there is one - is drawn as soon as
   * the page hands it over. Kept in state and refreshed only by the
   * refresher, a button the page added after the first paint stayed missing
   * until something else changed.
   */
  /*
   * Whether Edit may be pressed, and why not.
   *
   * This used to look at project permissions only, so a permission granted
   * globally did not count, and it read the raw updateRecordPermissions
   * field rather than going through the model's own accessor.
   *
   * It then looked at the record's update list alone. The form leaves out
   * every field its viewer may not change, and many columns are narrower
   * than their record - a project's name is not a Project Admin's to
   * change, its notification channels are a Billing Admin's - so somebody
   * the record let in but none of the card's fields did was handed an
   * Edit button that opened an empty form. The button now locks for them
   * too, naming what would open it (PermissionGate.checkFormUpdate).
   */
  const getUpdateGate: () => PermissionGateResult =
    (): PermissionGateResult => {
      const kindGate: PermissionGateResult = props.formFields
        ? PermissionGate.checkFormUpdate(
            model,
            props.formFields,
            privateRecordOptions,
          )
        : PermissionGate.check(model, ModelAction.Update, privateRecordOptions);

      // The kind's refusal names what is missing, so it is said first.
      return kindGate.isAllowed && props.editLock && !props.editLock.isAllowed
        ? props.editLock
        : kindGate;
    };

  // Edit, pressed once for the page that says so (startsEditing).
  const hasStartedEditingRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  useEffect(() => {
    if (
      !props.startsEditing ||
      !props.isEditable ||
      hasStartedEditingRef.current ||
      !getUpdateGate().isAllowed
    ) {
      return;
    }

    if (onBeforeEditRef.current && onBeforeEditRef.current() === false) {
      return;
    }

    hasStartedEditingRef.current = true;
    setShowModal(true);
  }, [props.startsEditing, props.isEditable, privateRecordOptions]);

  const cardButtons: Array<CardButtonSchema | ReactElement> = useMemo(() => {
    const updateGate: PermissionGateResult = getUpdateGate();

    let cardButtons: Array<CardButtonSchema | ReactElement> = [];

    /*
     * Without update permission the button stays where it is, locked, and the
     * tooltip names the permission that is missing. Removing it made the page
     * look like editing was not a thing rather than not allowed. It is only
     * dropped entirely when there is nothing honest to say - the permission
     * snapshot has not loaded, or the model declares no update permissions.
     */
    if (
      props.isEditable &&
      (updateGate.isAllowed || updateGate.disabledReason)
    ) {
      cardButtons.push({
        title: props.editButtonText || editTitle,
        buttonStyle: ButtonStyleType.NORMAL,
        disabled: !updateGate.isAllowed,
        tooltip: updateGate.disabledReason,
        onClick: () => {
          if (!updateGate.isAllowed) {
            return;
          }

          if (onBeforeEditRef.current && onBeforeEditRef.current() === false) {
            return;
          }
          setShowModal(true);
        },
        icon: props.editButtonIcon || IconProp.Edit,
      });
    }

    if (props.cardProps.buttons) {
      cardButtons = cardButtons.concat(...props.cardProps.buttons);
    }

    const moreMenuItems: Array<ReactElement> = [];

    if (props.documentationLink) {
      moreMenuItems.push(
        <MoreMenuItem
          key="documentation"
          text="View Documentation"
          icon={IconProp.Book}
          onClick={() => {
            openDocumentationLink(props.documentationLink!);
          }}
        />,
      );
    }

    if (props.videoLink) {
      moreMenuItems.push(
        <MoreMenuItem
          key="video"
          text="Watch Demo"
          icon={IconProp.Play}
          onClick={() => {
            Navigation.navigate(props.videoLink!, {
              openInNewTab: true,
            });
          }}
        />,
      );
    }

    if (moreMenuItems.length > 0) {
      cardButtons.push(
        <CardMoreMenu
          key="card-model-detail-more-menu"
          dataTestId="card-model-detail-more-menu"
        >
          {moreMenuItems}
        </CardMoreMenu>,
      );
    }

    return cardButtons;
    /*
     * props.refresher is the card's existing "something changed, look again"
     * signal. The permission snapshot arrives on an API response header, so a
     * one-shot read at mount could permanently show the wrong state. A page
     * usually writes its buttons as a literal, so they are new on every
     * render of the page, which looks again too.
     */
  }, [
    privateRecordOptions,
    props.editLock?.isAllowed,
    props.editLock?.disabledReason,
    props.refresher,
    props.isEditable,
    props.editButtonText,
    props.editButtonIcon,
    props.documentationLink,
    props.videoLink,
    props.cardProps.buttons,
    props.formFields,
    translator.language,
  ]);

  const notifySaved: (savedItem: TBaseModel) => void = (
    savedItem: TBaseModel,
  ): void => {
    // Read the record again, so the card shows what was just saved.
    readAgain();

    /*
     * The change saved and the card read again: without a word, the person
     * could not tell a save from a Cancel (#9120).
     */
    if (!props.hideSaveToast) {
      Toast.success(translator.translateText(CHANGES_SAVED) || CHANGES_SAVED);
    }

    /*
     * And so does the record's page header. A save can rename the record,
     * change its labels or the field its page is headed with (a user's email),
     * and the layout's ModelPage - "Team - Platform", "Project - Acme" - reads
     * its header once and kept the old name until a reload. Keyed on this
     * record, so no other header reads again.
     */
    if (editedModelId) {
      announceModelHeaderChanged({
        modelType: props.modelDetailProps.modelType,
        modelId: editedModelId,
      });
    }

    if (props.onSaveSuccess) {
      props.onSaveSuccess(savedItem);
    }
  };

  const inlineEditableFormFieldsByKey: Map<
    string,
    FormField<TBaseModel>
  > = useMemo(() => {
    const map: Map<string, FormField<TBaseModel>> = new Map();

    if (
      !props.enableInlineEdit ||
      !props.isEditable ||
      !props.formFields ||
      !editedModelId
    ) {
      return map;
    }

    if (!getUpdateGate().isAllowed) {
      return map;
    }

    const heldPermissions: HeldPermissions =
      PermissionGate.getHeldPermissions();
    const hasSnapshot: boolean = PermissionGate.hasPermissionSnapshot({
      held: heldPermissions,
    });

    for (const formField of props.formFields) {
      const key: string | undefined = formField.field
        ? Object.keys(formField.field)[0]
        : undefined;

      if (!key || map.has(key) || !isFieldEligibleForInlineEdit(formField)) {
        continue;
      }

      const canUpdateField: boolean =
        Boolean(formField.showEvenIfPermissionDoesNotExist) ||
        User.isMasterAdmin() ||
        PermissionGate.holdsColumnPermission(model, key, "update", {
          held: heldPermissions,
        });

      if (!canUpdateField) {
        continue;
      }

      // Write-only columns cannot be prefilled safely inline.
      if (
        hasSnapshot &&
        model.hasColumn(key) &&
        !PermissionGate.canReadColumn(model, key, { held: heldPermissions })
      ) {
        continue;
      }

      map.set(key, formField);
    }

    return map;
  }, [
    props.enableInlineEdit,
    props.isEditable,
    props.formFields,
    editedModelId?.toString(),
    privateRecordOptions,
    props.editLock?.isAllowed,
    props.refresher,
  ]);

  const renderInlineEditableFieldValue:
    | ((
        detailField: DetailField<TBaseModel>,
        renderedValue: ReactElement,
      ) => ReactElement)
    | undefined =
    props.enableInlineEdit &&
    item &&
    editedModelId &&
    inlineEditableFormFieldsByKey.size > 0
      ? (
          detailField: DetailField<TBaseModel>,
          renderedValue: ReactElement,
        ): ReactElement => {
          if (!detailField.key || detailField.inlineEdit === false) {
            return renderedValue;
          }

          if (detailField.getElement && detailField.inlineEdit !== true) {
            return renderedValue;
          }

          const fieldKey: string = String(detailField.key);
          const matchingFormField: FormField<TBaseModel> | undefined =
            inlineEditableFormFieldsByKey.get(fieldKey);

          if (!matchingFormField) {
            return renderedValue;
          }

          return (
            <InlineEditableField<TBaseModel>
              fieldKey={fieldKey}
              fieldTitle={
                detailField.title || matchingFormField.title || fieldKey
              }
              formField={matchingFormField}
              item={item}
              modelType={props.modelDetailProps.modelType}
              modelId={editedModelId}
              modelAPI={props.modelAPI}
              createOrUpdateApiUrl={props.createOrUpdateApiUrl}
              renderedValue={renderedValue}
              isEditing={inlineEditingFieldKey === fieldKey}
              onStartEdit={() => {
                if (
                  onBeforeEditRef.current &&
                  onBeforeEditRef.current() === false
                ) {
                  return;
                }
                setInlineEditingFieldKey(fieldKey);
              }}
              onCancelEdit={() => {
                setInlineEditingFieldKey(null);
              }}
              onSaved={(updatedModel: TBaseModel) => {
                setInlineEditingFieldKey(null);
                notifySaved(updatedModel);
              }}
            />
          );
        }
      : undefined;

  return (
    <>
      <Card {...props.cardProps} variant={cardVariant} buttons={cardButtons}>
        {/*
         * On a page the fields sit under a rule across the card, apart from
         * its header. In a section of a card (CardSections or variant="section")
         * a rule across it is the divider between two sections, so one here
         * would read as the start of a section with no title: the fields follow
         * the header as they do in a card without one. A card with no header
         * has no rule: nothing is above its fields.
         */}
        <div
          className={bodyClassName}
          data-testid="card-model-detail-body"
        >
          <ModelDetail
            {...props.modelDetailProps}
            // After the spread: a page's refresher adds to it, never replaces it.
            refresher={readAgainCount}
            modelAPI={props.modelAPI}
            renderFieldValue={renderInlineEditableFieldValue}
            onItemLoaded={(item: TBaseModel) => {
              setItem(item);
              if (props.modelDetailProps.onItemLoaded) {
                props.modelDetailProps.onItemLoaded(item);
              }
            }}
          />
          {props.children}
        </div>
      </Card>

      {showModel ? (
        <ModelFormModal<TBaseModel>
          title={
            props.editModalTitle
              ? translator.translateText(props.editModalTitle) ||
                props.editModalTitle
              : editTitle
          }
          isTitleTranslated={true}
          description={props.editModalDescription}
          modalWidth={props.createEditModalWidth}
          modelAPI={props.modelAPI}
          onClose={() => {
            setShowModal(false);
          }}
          submitButtonText={`Save Changes`}
          onBeforeUpdate={props.onBeforeUpdate}
          onSuccess={(savedItem: TBaseModel) => {
            setShowModal(false);
            notifySaved(savedItem);
          }}
          name={props.name}
          modelType={props.modelDetailProps.modelType}
          formProps={{
            id: `edit-${model.singularName?.toLowerCase()}-from`,
            fields: props.formFields || [],
            name: props.name,
            formType: FormType.Update,
            modelType: props.modelDetailProps.modelType,
            steps: props.formSteps || [],
            createOrUpdateApiUrl: props.createOrUpdateApiUrl,
            ...(props.ruleCriteriaSubject
              ? { ruleCriteriaSubject: props.ruleCriteriaSubject }
              : {}),
            onItemFetched: props.onEditFormItemFetched,
          }}
          modelIdToEdit={editedModelId}
        />
      ) : (
        <></>
      )}
    </>
  );
};

export default CardModelDetail;
