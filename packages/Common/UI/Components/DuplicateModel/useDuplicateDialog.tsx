import API from "../../Utils/API/API";
import { getDialogWhatFailed } from "../../Utils/DialogWhatFailed";
import { errorInSentence } from "../../Utils/ErrorInSentence";
import LeaveGuard, { LeavePageFunction } from "../../Utils/LeaveGuard";
import { getDisplayNameColumn } from "../../Utils/ModelDisplayName";
import Navigation from "../../Utils/Navigation";
import { joinSentences } from "../../Utils/SentenceSeparator";
import {
  TranslatableTerm,
  translatableTerm,
  translateNamedAction,
  translationKey,
  Translator,
} from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import { ButtonStyleType } from "../Button/Button";
import BasicFormModal from "../FormModal/BasicFormModal";
import { ModelField } from "../Forms/ModelForm";
import FormValues from "../Forms/Types/FormValues";
import ConfirmModal from "../Modal/ConfirmModal";
import { fetchDuplicateName, getDuplicateNameColumn } from "./DuplicateName";
import {
  DuplicatePart,
  DuplicatePlan,
  getPartsForThisPerson,
} from "./DuplicatePlan";
import { duplicateRecord, DuplicateStoppedError } from "./DuplicateRecord";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import React, { MutableRefObject, ReactElement, useRef, useState } from "react";

// A copy that was begun and is gone again: what could not be added, and why.
const COPY_TAKEN_AWAY: string = translationKey(
  "The copy was deleted again, as its {{parts}} could not be added. {{error}}",
);

// A copy that was begun, could not be finished and could not be deleted.
const COPY_NOT_FINISHED: string = translationKey(
  "{{name}} is not finished: its {{parts}} could not be added. Delete it, or add what is missing. {{error}}",
);

/*
 * DUPLICATE: A COPY, NAMED AND OPENED.
 *
 * Duplicate looks up the name the copy starts with (DuplicateName: the
 * original's name, numbered past the project's names), then opens the dialog
 * with that name filled in. It says what the copy has and what stays with
 * the original. Duplicate in the dialog makes the copy (DuplicateRecord) and
 * opens it.
 *
 * The dialog stays until the copy is finished, and so does the page: closing
 * either would stop nothing, and nobody would be there to be told. A refusal
 * - a name the server's unique check finds taken, a rule this person may not
 * add - is shown in the dialog with what was typed, so the name can be
 * changed and Duplicate pressed again. A copy that could be neither finished
 * nor deleted is told in a dialog of its own: pressing Duplicate again would
 * make a second one beside it.
 */

// The page a copy opens on.
export type GetCopyRoute<TBaseModel extends BaseModel> = (
  copy: TBaseModel,
) => Route | URL | Promise<Route | URL>;

export interface DuplicateDialog {
  // Opens the dialog for the copy of a record, once its name is looked up.
  open: (recordId: ObjectID) => Promise<void>;
  // Busy from the press that opens the dialog until the copy opens.
  isBusy: boolean;
  element: ReactElement;
}

/**
 * The copy's own page as its list opens it: its id added to the list's route.
 */
export function getCopyRouteInList<TBaseModel extends BaseModel>(
  listRoute: Route | undefined,
): GetCopyRoute<TBaseModel> | undefined {
  return (
    listRoute &&
    ((copy: TBaseModel): Route => {
      return new Route(listRoute.toString()).addRoute(
        `/${copy.id?.toString()}`,
      );
    })
  );
}

/**
 * What a card or a dialog says of a plan's copy: what it has and what stays,
 * and what stays because this person may not copy it.
 */
export function getDuplicateDescription<TBaseModel extends BaseModel>(
  plan: DuplicatePlan<TBaseModel>,
  translator: Translator,
): string {
  const sentences: Array<string> = [
    plan.description,
    ...getPartsForThisPerson(plan.parts).staying.map(
      (part: DuplicatePart): string => {
        return part.staysWhenNotAllowed || "";
      },
    ),
  ];

  return joinSentences(
    sentences.map((sentence: string): string => {
      return translator.translateText(sentence) || sentence;
    }),
  );
}

export function getDuplicateTitle(
  modelType: { new (): BaseModel },
  translator: Translator,
): string {
  return translateNamedAction(translator, {
    template: "Duplicate {{itemName}}",
    itemName: new modelType().singularName || "",
  });
}

// What the dialog's fields hold, as the record keeps it.
function getAnswers<TBaseModel extends BaseModel>(
  plan: DuplicatePlan<TBaseModel>,
  values: FormValues<TBaseModel>,
): Dictionary<unknown> {
  const answered: BaseModel = BaseModel.fromJSONObject(
    values as JSONObject,
    plan.modelType,
  );
  const answers: Dictionary<unknown> = {};

  for (const field of plan.fields) {
    const column: string | undefined = Object.keys(field.field || {})[0];

    if (column) {
      answers[column] = answered.getValue(column);
    }
  }

  return answers;
}

/*
 * A list whose records are not copied by a plan has none: its dialog never
 * opens.
 */
function useDuplicateDialog<TBaseModel extends BaseModel>(data: {
  plan: DuplicatePlan<TBaseModel> | undefined;
  // Without it the dialog closes on the page it was opened on.
  getCopyRoute: GetCopyRoute<TBaseModel> | undefined;
}): DuplicateDialog {
  const { plan, getCopyRoute } = data;
  const translator: Translator = useTranslator();
  const [recordId, setRecordId] = useState<ObjectID | null>(null);
  // The copy's name being looked up, before the dialog opens.
  const [isPreparing, setIsPreparing] = useState<boolean>(false);
  // The copy being made: from Duplicate in the dialog until it opens.
  const [isCopying, setIsCopying] = useState<boolean>(false);
  // What the dialog's form starts with: the copy's name.
  const [initialValues, setInitialValues] = useState<FormValues<TBaseModel>>(
    {},
  );
  // Why there is no copy, shown in the dialog.
  const [refusal, setRefusal] = useState<string>("");
  // What a copy lacks that is there and is not finished.
  const [unfinished, setUnfinished] = useState<string>("");

  /*
   * One lookup per press: a second click lands before the button has
   * re-rendered as busy.
   */
  const isOpening: MutableRefObject<boolean> = useRef<boolean>(false);

  const openDialog: (id: ObjectID) => Promise<void> = async (
    id: ObjectID,
  ): Promise<void> => {
    if (!plan || isOpening.current) {
      return;
    }

    isOpening.current = true;

    const nameColumn: string | null = getDuplicateNameColumn({
      model: new plan.modelType(),
      fieldsToChange: plan.fields,
    });
    let copyName: string = "";

    if (nameColumn) {
      setIsPreparing(true);
      copyName = await fetchDuplicateName<TBaseModel>({
        modelType: plan.modelType,
        modelId: id,
        nameColumn,
      });
      setIsPreparing(false);
    }

    // Without a name to fill in, the dialog asks for one.
    setInitialValues(
      (nameColumn && copyName
        ? { [nameColumn]: copyName }
        : {}) as FormValues<TBaseModel>,
    );
    setRecordId(id);
    isOpening.current = false;
  };

  const closeDialog: () => void = (): void => {
    setRecordId(null);
    setRefusal("");
  };

  const getReason: (thrown: unknown) => string = (thrown: unknown): string => {
    if (!(thrown instanceof DuplicateStoppedError)) {
      return API.getFriendlyMessage(thrown);
    }

    const { unfinishedCopy }: DuplicateStoppedError = thrown;
    const parts: TranslatableTerm = translatableTerm(thrown.partName, {
      inSentence: true,
    });
    const reason: string = API.getFriendlyMessage(thrown.reason);

    if (!unfinishedCopy) {
      return translator.translateTemplate(COPY_TAKEN_AWAY, {
        parts: parts,
        error: errorInSentence(reason),
      });
    }

    const nameColumn: string | null = getDisplayNameColumn(unfinishedCopy);

    return translator.translateTemplate(COPY_NOT_FINISHED, {
      name: String((nameColumn && unfinishedCopy.getValue(nameColumn)) || ""),
      parts: parts,
      error: errorInSentence(reason),
    });
  };

  const makeCopy: (values: FormValues<TBaseModel>) => Promise<void> = async (
    values: FormValues<TBaseModel>,
  ): Promise<void> => {
    if (!plan || !recordId) {
      return;
    }

    setRefusal("");
    setIsCopying(true);

    /*
     * A tab closed now would leave a copy without its last parts, so the
     * browser asks first. A step to another page of the Dashboard waits, and
     * is taken in place of the one to the copy.
     */
    const asked: { step?: LeavePageFunction } = {};
    const letGo: () => void = LeaveGuard.hold(
      (leave: LeavePageFunction): void => {
        asked.step = leave;
      },
    );
    let copy: TBaseModel | null = null;

    try {
      copy = await duplicateRecord<TBaseModel>({
        plan,
        recordId,
        answers: getAnswers(plan, values),
      });
    } catch (thrown) {
      if (thrown instanceof DuplicateStoppedError && thrown.unfinishedCopy) {
        closeDialog();
        setUnfinished(getReason(thrown));
      } else {
        setRefusal(getReason(thrown));
      }
    } finally {
      letGo();
      setIsCopying(false);
    }

    if (!copy) {
      return;
    }

    closeDialog();

    if (asked.step) {
      asked.step();
    } else if (getCopyRoute) {
      Navigation.navigate(await getCopyRoute(copy), { forceNavigate: true });
    }
  };

  const title: string = plan
    ? getDuplicateTitle(plan.modelType, translator)
    : "";

  return {
    open: openDialog,
    isBusy: isPreparing || isCopying,
    element: (
      <>
        {plan && recordId ? (
          <BasicFormModal<TBaseModel>
            title={title}
            isTitleTranslated={true}
            description={getDuplicateDescription(plan, translator)}
            isSubmitting={isCopying}
            isCloseDisabled={isCopying}
            error={refusal || undefined}
            onSubmit={(values: TBaseModel) => {
              void makeCopy(values as FormValues<TBaseModel>);
            }}
            onClose={closeDialog}
            submitButtonText={title}
            formProps={{
              fields: plan.fields as Array<ModelField<TBaseModel>>,
              initialValues: initialValues,
            }}
          />
        ) : (
          <></>
        )}

        {unfinished ? (
          <ConfirmModal
            title="Duplicate Error"
            description={unfinished}
            // What failed is the Duplicate the person pressed (#7680).
            errorWhatFailed={getDialogWhatFailed(translator, title)}
            onSubmit={() => {
              setUnfinished("");
            }}
            submitButtonText="Close"
            submitButtonType={ButtonStyleType.NORMAL}
          />
        ) : (
          <></>
        )}
      </>
    ),
  };
}

export default useDuplicateDialog;
