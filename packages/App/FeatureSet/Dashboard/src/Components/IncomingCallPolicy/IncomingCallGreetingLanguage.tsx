import {
  INCOMING_CALL_GREETING_LANGUAGE_TEST_ID,
  INCOMING_CALL_GREETING_VOICE_TEST_ID,
  IncomingCallGreetingLanguageCopy,
} from "./IncomingCallPolicySettingsCopy";
import { getUserLanguageLabelOfCode } from "../UserLanguage/UserLanguageOptions";
import IncomingCallPolicy from "Common/Models/DatabaseModels/IncomingCallPolicy";
import ProjectCallSMSConfig from "Common/Models/DatabaseModels/ProjectCallSMSConfig";
import {
  INCOMING_CALL_GREETING_LANGUAGES,
  IncomingCallGreetingSpeech,
  getIncomingCallGreetingLanguage,
  getIncomingCallGreetingSpeech,
} from "Common/Types/IncomingCall/IncomingCallGreetingLanguage";
import ObjectID from "Common/Types/ObjectID";
import { DEFAULT_READER_LANGUAGE } from "Common/Types/ReaderLanguage";
import { getReadingDirection } from "Common/Types/ReadingDirection";
import { joinCallVoiceFacts } from "Common/UI/Components/CallVoice/CallVoiceOptions";
import { DropdownOption } from "Common/UI/Components/Dropdown/Dropdown";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * THE LANGUAGE AN INCOMING CALL POLICY'S MESSAGES ARE WRITTEN IN, AND THE
 * VOICE THAT SPEAKS THEM (#11549).
 *
 * A team writes its greetings in its own language; the call speaks them,
 * and OneUptime's own words, with that language's voice of the kind the
 * policy's Twilio config chose (Types/IncomingCall/IncomingCallGreetingLanguage).
 * The Voice Messages card names the language, each in its own words as a
 * person's language is named on User Profile, and under it the voice that
 * speaks it - or, for a config that keeps its default voice, that the call
 * is spoken in English, and what changes that. English is what a policy
 * says until its team chooses: the picker's placeholder, which clearing it
 * picks.
 *
 * The config's voice is read from the config itself, as its reader may
 * read it: a reader who may read the policy and not its config is told the
 * language alone.
 */

// The languages besides English, each in its own words: "Deutsch (German)".
export const INCOMING_CALL_GREETING_LANGUAGE_OPTIONS: Array<DropdownOption> =
  INCOMING_CALL_GREETING_LANGUAGES.filter((language: string): boolean => {
    return language !== DEFAULT_READER_LANGUAGE;
  }).map((language: string): DropdownOption => {
    return {
      value: language,
      label: getUserLanguageLabelOfCode(language),
      // Each language in its own words, drawn as written.
      isUserContent: true,
    };
  });

/*
 * What the card says of the voice, or null when it says none: the voice
 * that speaks the messages, the language's or the config's own; that a
 * language other than English is spoken in English, through a config that
 * keeps its default voice. Nothing for English in the default voice - as
 * every policy always sounded - nor while the config's voice is not known
 * (`callVoice` undefined): no config yet, or one its reader may not read.
 */
export function getIncomingCallGreetingVoiceSentence(
  translator: Translator,
  data: {
    greetingLanguage: string | null | undefined;
    // The config's voice: one, none (null) - its default - or not known.
    callVoice: string | null | undefined;
  },
): string | null {
  if (data.callVoice === undefined) {
    return null;
  }

  const language: string = getIncomingCallGreetingLanguage(
    data.greetingLanguage,
  );
  const speech: IncomingCallGreetingSpeech = getIncomingCallGreetingSpeech({
    accountVoice: data.callVoice,
    greetingLanguage: language,
  });

  if (speech.voice && speech.language === language) {
    return translator.translateTemplate(
      IncomingCallGreetingLanguageCopy.spokenBy,
      {
        voice: joinCallVoiceFacts(
          [speech.voice.name, speech.voice.provider],
          translator.language,
        ),
      },
    );
  }

  if (language !== DEFAULT_READER_LANGUAGE) {
    return translator.translateText(
      IncomingCallGreetingLanguageCopy.spokenInEnglish,
    )!;
  }

  return null;
}

// The voice of the policy's Twilio config, as its reader may read it.
function useConfigCallVoice(
  configId: ObjectID | null | undefined,
): string | null | undefined {
  const [callVoice, setCallVoice] = useState<string | null | undefined>(
    undefined,
  );
  const id: string = configId?.toString() || "";

  useEffect(() => {
    setCallVoice(undefined);

    if (!id) {
      return;
    }

    let isCurrent: boolean = true;

    ModelAPI.getItem<ProjectCallSMSConfig>({
      modelType: ProjectCallSMSConfig,
      id: new ObjectID(id),
      select: {
        twilioCallVoice: true,
      },
    })
      .then((config: ProjectCallSMSConfig | null): void => {
        if (isCurrent && config) {
          setCallVoice(config.twilioCallVoice?.toString() || null);
        }
      })
      .catch((): void => {
        // Not readable: the language is said alone.
      });

    return () => {
      isCurrent = false;
    };
  }, [id]);

  return callVoice;
}

export interface ComponentProps {
  policy: IncomingCallPolicy;
}

// The language, in its own words and its own direction, and the voice under it.
const IncomingCallGreetingLanguage: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const language: string = getIncomingCallGreetingLanguage(
    props.policy.greetingLanguage,
  );
  const callVoice: string | null | undefined = useConfigCallVoice(
    props.policy.projectCallSMSConfigId,
  );
  const voiceSentence: string | null = getIncomingCallGreetingVoiceSentence(
    translator,
    {
      greetingLanguage: language,
      callVoice: callVoice,
    },
  );

  return (
    <span className="flex flex-col gap-0.5">
      {language === DEFAULT_READER_LANGUAGE ? (
        // English, in the reader's own word for it.
        <span
          className="w-fit text-gray-900"
          data-testid={INCOMING_CALL_GREETING_LANGUAGE_TEST_ID}
        >
          {translator.translateText(
            IncomingCallGreetingLanguageCopy.placeholder,
          )}
        </span>
      ) : (
        <span
          lang={language}
          dir={getReadingDirection(language)}
          className="w-fit text-gray-900"
          data-testid={INCOMING_CALL_GREETING_LANGUAGE_TEST_ID}
        >
          {getUserLanguageLabelOfCode(language)}
        </span>
      )}
      {voiceSentence ? (
        <span
          className="text-sm text-gray-600"
          data-testid={INCOMING_CALL_GREETING_VOICE_TEST_ID}
        >
          {voiceSentence}
        </span>
      ) : (
        <></>
      )}
    </span>
  );
};

export default IncomingCallGreetingLanguage;
