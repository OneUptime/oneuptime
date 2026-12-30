import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import Link from "Common/UI/Components/Link/Link";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import { getInsightRoute } from "./InsightHighlights";
import { InsightReason } from "./InsightNotedReason";

export interface ComponentProps {
  reason: InsightReason;
}

/*
 * Why an insight stands where it does, in the reader's language. The insight
 * it is related to is named by its title and opens; until its title is read,
 * and for a reader who may not read it, it is "another insight".
 */
const InsightReasonSentence: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { relatedTo, date } = props.reason;
  const [title, setTitle] = useState<string>("");

  useEffect(() => {
    setTitle("");

    if (!relatedTo) {
      return;
    }

    let isCurrent: boolean = true;

    ModelAPI.getItem<AIInsight>({
      modelType: AIInsight,
      id: new ObjectID(relatedTo),
      select: { title: true },
    })
      .then((insight: AIInsight | null) => {
        if (isCurrent) {
          setTitle(insight?.title || "");
        }
      })
      .catch(() => {
        // The sentence stands without the title.
      });

    return () => {
      isCurrent = false;
    };
  }, [relatedTo]);

  if (!relatedTo) {
    return (
      <>
        {translator.translateTemplate(
          props.reason.sentence,
          date && {
            date: OneUptimeDate.getDateAsLocalDayMonthYearString(date),
          },
        )}
      </>
    );
  }

  return (
    <TranslatedSentence
      template={props.reason.sentence}
      slots={{
        insight: title ? (
          <Link
            to={getInsightRoute(relatedTo)}
            className="font-medium text-indigo-600 hover:text-indigo-800 hover:underline [overflow-wrap:anywhere]"
          >
            {title}
          </Link>
        ) : (
          translator.translateText("another insight")
        ),
      }}
    />
  );
};

export default InsightReasonSentence;
