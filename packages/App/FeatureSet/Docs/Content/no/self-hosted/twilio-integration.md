# Twilio-integrasjon

En selvdriftet OneUptime sender SMS- og talevarsler gjennom din egen Twilio-konto, og du betaler Twilio direkte. Twilio-påloggingsinformasjonen lagrer du i OneUptimes dashbord, for ett prosjekt eller for hele installasjonen. En installasjon som rulles ut fra kode, kan i stedet angi kontoen for hele installasjonen med miljøvariabler, som Helm-chartet og Docker Compose sender videre: se [Angi kontoen for hele installasjonen med miljøvariabler](#angi-kontoen-for-hele-installasjonen-med-miljøvariabler).

> [!NOTE]
> En gammel migrering importerte `TWILIO_ACCOUNT_SID`, `TWILIO_AUTH_TOKEN` og `TWILIO_PHONE_NUMBER` én gang; å endre disse variablene oppdaterer ikke påloggingsinformasjonen i en eksisterende installasjon. Det gjør `GLOBAL_TWILIO_`-variablene nedenfor.

:::cards
- [Klargjør Twilio-kontoen](#1-klargjør-twilio-kontoen): Påloggingsinformasjon, et telefonnummer og kontoens grenser.
- [Lagre påloggingsinformasjonen](#2-lagre-påloggingsinformasjonen-i-oneuptime): For ett prosjekt, eller for hele installasjonen.
- [Konfigurer nettverkstilgang](#3-konfigurer-nettverkstilgang): Hva Twilio må nå på serveren din, og når.
- [Bekreft telefonnumre](#5-bekreft-teammedlemmenes-telefonnumre): Hvordan teammedlemmenes numre bekreftes.
:::

## 1. Klargjør Twilio-kontoen

:::steps
### Kopier påloggingsinformasjonen

Åpne [Twilio Console](https://console.twilio.com/), og kopier **Account SID** og **Auth Token**.

### Skaff et telefonnummer

Skaff et Twilio-telefonnummer med SMS- og/eller talefunksjonene du trenger; Twilio Console viser hva hvert nummer kan. Bruk formatet E.164 med landskode for avsender- og mottakernumre. Der ingen nummer kan begge deler, skaffer du ett for anrop og ett for SMS: se [Egne numre for anrop og SMS](#egne-numre-for-anrop-og-sms).

### Sjekk kontoens grenser

Sjekk saldoen på kontoen, tillatelsene for mottakerland og gjeldende krav til registrering av avsendere. Prøvekontoer har begrensninger på mottakere, geografi og annet som kan hindre ekte varsler fra OneUptime i å fungere; les [Twilios dokumentasjon om kontoer og prøveperioden](https://www.twilio.com/docs/usage/tutorials/how-to-use-your-free-trial-account) før du tester. Bruk en oppgradert konto i produksjon.
:::

## 2. Lagre påloggingsinformasjonen i OneUptime

Lagre påloggingsinformasjonen for ett prosjekt, eller én gang for hele installasjonen:

| | Prosjektkonfigurasjon | Konfigurasjon for hele installasjonen |
| --- | --- | --- |
| Hvor | Kortet **Twilio-konfigurasjon** under **Flere innstillinger** på **Prosjektinnstillinger > Varslinger > Varslingskanaler** | **Admin Dashboard > Innstillinger > Anrop og SMS** |
| Hvem kan angi den | **Prosjekteier**, **Prosjektadministrator** eller **Create Call and SMS** i en egendefinert rolle | En master-admin |
| Hvem kan lese dens Auth Token | **Prosjekteier**, **Prosjektadministrator** eller **Read Call and SMS** i en egendefinert rolle. Andre som ser konfigurasjonen, ser resten av den; tokenet lagres kryptert | En master-admin |
| Brukes til | SMS til prosjektets medlemmer så lenge den er prosjektstandarden for SMS, anrop til dem så lenge den er prosjektstandarden for anrop, statussidene den er tildelt, og policyene for innkommende anrop som bruker den | SMS og anrop til medlemmene i alle prosjekter som ikke har en standardkonfigurasjon for dem |

Slik legger du til en prosjektkonfigurasjon:

:::steps
1. Gå til **Prosjektinnstillinger > Varslinger > Varslingskanaler**, og åpne **Flere innstillinger**.
2. Velg **Opprett Twilio-konfigurasjon** i **Twilio-konfigurasjon**.
3. Skriv inn et navn, og velg under **Bruk denne kontoen til** hva kontoen sender: **Anrop og SMS**, **Bare SMS** eller **Bare anrop**. Skriv deretter inn **Twilio-konto-SID**, **Twilio-autentiseringstoken** og nummeret valget ber om: **Twilio primært telefonnummer** for anrop, eller **Twilio SMS-telefonnumre** for **Bare SMS**. Under **Flere felt** kan du også skrive inn kommaseparerte **Twilio sekundære telefonnumre** for andre land, og **Twilio SMS-telefonnumre** hvis numrene dine ikke kan sende SMS.
4. **Angi som prosjektstandard** er slått på for prosjektets første konfigurasjon, så SMS og anrop til prosjektets medlemmer, også vaktvarslinger, går gjennom den med en gang du lagrer. Slå den av hvis kontoen bare er for statussider eller innkommende anrop. En senere konfigurasjon starter med bryteren av: Slå den på, eller velg **Angi som prosjektstandard** i konfigurasjonens radmeny for å flytte disse meldingene dit. En API-forespørsel som utelater `isProjectDefault`, behandles på samme måte. For en konfigurasjon som bare ville tatt SMS-ene eller bare anropene, sier menyen hvilke: **Angi som prosjektstandard for SMS** eller **Angi som prosjektstandard for anrop**.
5. Lagre. Et prosjekt har én standard for SMS og én for anrop, så en konfigurasjon satt til **Bare SMS** og en satt til **Bare anrop** kan begge være standard: se [En konto bare for SMS, eller bare for anrop](#en-konto-bare-for-sms-eller-bare-for-anrop). Statussider bruker konfigurasjonen som er uttrykkelig tildelt hver statusside.

> [!IMPORTANT]
> **SMS** og **Telefonanrop** er av fra start i hvert prosjekt, og så lenge de er av, kan ingen i prosjektet legge til et telefonnummer for dem. En Prosjekteier, en **Faktureringsadministrator** eller noen med **Manage Billing** slår dem på i kortet **Varslingskanaler** på samme side.
:::

For en standard for hele installasjonen kan en administrator i stedet åpne **Admin Dashboard > Innstillinger > Anrop og SMS**, velge hva kontoen sender, redigere Twilio-påloggingsinformasjonen og telefonnumrene og lagre. Medlemmenes varslinger bruker denne globale konfigurasjonen når prosjektet deres ikke har en standard. Hold Auth Token hemmelig.

### Angi kontoen for hele installasjonen med miljøvariabler

En ny installasjon kan starte med SMS og anrop som virker, uten noe å sette opp for hånd: angi kontoen for hele installasjonen med miljøvariabler, fra Terraform eller det som ellers ruller ut OneUptime. Så snart `GLOBAL_TWILIO_ACCOUNT_SID` er angitt, er kontoen den variablene beskriver. Kontoen som er lagret i **Admin Dashboard > Innstillinger > Anrop og SMS**, brukes ikke, og den siden viser denne kontoen skrivebeskyttet, hvert felt med variabelen som angir det. La `GLOBAL_TWILIO_ACCOUNT_SID` stå tom for i stedet å sette opp kontoen i Admin Dashboard. Prosjektkonfigurasjoner berøres ikke.

| Variabel | Helm-verdi | Hva den inneholder |
| --- | --- | --- |
| `GLOBAL_TWILIO_ACCOUNT_SID` | `twilio.accountSid` | Account SID. Først når den er angitt, leser OneUptime de andre variablene |
| `GLOBAL_TWILIO_AUTH_TOKEN` | `twilio.authToken`, eller en Secret som er navngitt i `twilio.existingSecret.name` | Auth Token |
| `GLOBAL_TWILIO_USED_FOR` | `twilio.usedFor` | `calls-and-sms` (også når den er tom), `sms-only` eller `calls-only` |
| `GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER` | `twilio.primaryPhoneNumber` | Nummeret anrop går ut fra, med landskode. Ikke nødvendig for `sms-only` |
| `GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS` | `twilio.secondaryPhoneNumbers` | Valgfritt, kommaseparert: numre som brukes i stedet for primærnummeret for mottakere i sitt land |
| `GLOBAL_TWILIO_SMS_PHONE_NUMBERS` | `twilio.smsPhoneNumbers` | Kommaseparerte numre som hver SMS sendes fra. Påkrevd for `sms-only` |
| `GLOBAL_TWILIO_CALL_VOICE` | `twilio.callVoice` | Valgfritt: stemmen anropene bruker, en av stemmene i [Stemmen anropene bruker](#stemmen-anropene-bruker). Den leses med eller uten `GLOBAL_TWILIO_ACCOUNT_SID`, og så lenge den er angitt, viser **Stemme for anrop** i Admin Dashboard den skrivebeskyttet |
| `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` | `twilio.letProjectsChooseCallVoice` | Valgfritt: `true` eller `false`, om hvert prosjekt velger sin egen stemme, som i [Prosjekter som velger sin egen stemme](#prosjekter-som-velger-sin-egen-stemme). Den leses med eller uten `GLOBAL_TWILIO_ACCOUNT_SID`, og så lenge den er angitt, viser **La prosjekter velge stemmen for anropene sine** i Admin Dashboard den låst |

Med Helm angir du dem under `twilio` i dine values. For å holde auth-tokenet utenfor de values Helm lagrer med hver release, legger du det i en Secret du selv administrerer, og angir den Secret-en i `twilio.existingSecret.name`:

```bash
kubectl create secret generic oneuptime-twilio --namespace oneuptime \
  --from-literal=authToken=YOUR_TWILIO_AUTH_TOKEN
```

```yaml
twilio:
  accountSid: ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX
  usedFor: calls-and-sms
  primaryPhoneNumber: "+14155550100"
  existingSecret:
    name: oneuptime-twilio
```

Sett telefonnumre i anførselstegn i en values-fil, og send dem med `--set-string` i stedet for `--set`: uten anførselstegn er `+14155550100` et tall, som chartet avviser. Chartet avviser også andre `twilio`-verdier uten `twilio.accountSid` (alle unntatt `twilio.callVoice` og `twilio.letProjectsChooseCallVoice`, som gjelder uansett hvem som angir kontoen), en Account SID uten auth-token, et auth-token som er angitt både i `twilio.authToken` og i en Secret, en `twilio.callVoice` som ikke er en av stemmene, og en `twilio.letProjectsChooseCallVoice` som ikke er `true` eller `false`. Med Terraform angir du de samme verdiene på en `helm_release`, med auth-tokenet som en sensitiv verdi.

Med Docker Compose angir du `GLOBAL_TWILIO_`-innstillingene i `config.env` og kjører deretter `npm run start` for å gjenopprette containerne.

OneUptime leser variablene når den starter. Hvis én av dem er feil, for eksempel et telefonnummer OneUptime ikke kan lese, eller et manglende auth-token, sender kontoen ingen SMS-er og foretar ingen anrop før det er rettet; serverens logg, **Admin Dashboard > Innstillinger > Anrop og SMS** og sjekklisten på `/admin/setup` nevner variabelen. En `GLOBAL_TWILIO_CALL_VOICE` som ikke navngir en stemme OneUptime tilbyr, stopper ingen anrop: anrop bruker kontoens standardstemme til den er rettet, og de samme tre stedene nevner den. En `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` som verken er `true` eller `false`, lar ingen prosjekter velge stemme før den er rettet, og de samme tre stedene nevner også den. Auth-tokenet vises aldri. For å endre kontoen endrer du variablene og starter OneUptime på nytt: Admin Dashboard endrer den ikke.

### Administrer prosjektkonfigurasjoner med Terraform

En prosjektkonfigurasjon er også ressursen `oneuptime_call_and_sms_config` i [Terraform-provideren](/docs/terraform/index), og en datakilde med samme navn leser én. Auth Token er sensitivt, så planer, logger og utdata viser det aldri. Send det inn i en sensitiv variabel:

```hcl
variable "twilio_auth_token" {
  type      = string
  sensitive = true
}

resource "oneuptime_call_and_sms_config" "production" {
  name                        = "Production Twilio"
  used_for                    = "Calls and SMS"
  twilio_account_sid          = "ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX"
  twilio_auth_token           = var.twilio_auth_token
  twilio_primary_phone_number = "+14155550100"
  is_project_default          = true
}
```

- **Prosjektstandard.** Terraform gjør bare en konfigurasjon til prosjektets standard med `is_project_default = true`. Utelates den, sender Terraform `false`, så et prosjekts første konfigurasjon blir ikke standard slik den blir i dashbordet. Sett den på én konfigurasjon for hver type melding: to med samme `used_for` som begge setter den, tar standarden fra hverandre ved hver apply. OneUptime setter `is_project_default_for_sms` og `is_project_default_for_calls`, som Terraform bare leser.
- **Telefonnumre.** Skriv hvert nummer med `+` og landskoden. Mellomrom, bindestreker, punktum og parenteser mellom sifrene går fint: OneUptime lagrer `+1 415 555 0100` som `+14155550100`, og Terraform leser det som nummeret du skrev, så en plan viser ingen endringer.
- **API-nøkkel.** Nøkkelen Terraform bruker, må kunne lese Auth Token: **Prosjekteier**, **Prosjektadministrator** eller **Read Call and SMS** i en egendefinert rolle, i tillegg til å opprette og redigere konfigurasjoner. Med en nøkkel som ikke kan det, mislykkes lesingen av konfigurasjonen, og feilen sier hvem som kan lese tokenet.
- **Referanser.** `call_sms_config_id` på en statusside og `project_call_sms_config_id` på en policy for innkommende anrop tar konfigurasjonens `id`.

### Egne numre for anrop og SMS

Et Twilio-nummer kan ringe og sende SMS, eller bare én av delene, og i noen land kan ingen nummer begge deler: nasjonale numre kan være bare for tale, mens SMS krever et mobilnummer. En konfigurasjon, et prosjekts eller installasjonens, kan angi numre for SMS under **Flere felt**:

| Felt | Hva som går ut fra det |
| --- | --- |
| **Twilio primært telefonnummer** | Anrop, og SMS så lenge det ikke er angitt SMS-numre |
| **Twilio sekundære telefonnumre** | Anrop, og SMS så lenge det ikke er angitt SMS-numre, til mottakere i landet til hvert nummer |
| **Twilio SMS-telefonnumre** | Hver SMS når de er angitt: fra nummeret i mottakerens land, ellers fra det første |

Hvis nummeret ditt bare kan ringe, beholder du det som **Twilio primært telefonnummer** og skriver inn et nummer som kan sende SMS, for eksempel et mobilnummer, under **Twilio SMS-telefonnumre**. Så snart en konfigurasjon angir SMS-numre, går ingen SMS ut fra de andre numrene dens, så angi hvert nummer som skal sende SMS.

En konfigurasjon uten SMS-numre sender SMS fra de samme numrene som anrop, som før. **Send test-SMS** og **Send testanrop** går ut fra nummeret en ekte SMS eller et ekte anrop til samme mottaker ville gått ut fra. Hvis Twilio avviser en SMS med feil 21606, kan ikke nummeret sende SMS: legg til et som kan, under **Twilio SMS-telefonnumre**.

> [!NOTE]
> Hvilke numre som kan sende SMS, og om en avsender må registreres først, varierer fra land til land: der registrering kreves, kan en SMS fra et uregistrert nummer bli blokkert eller merket som spam. Før du stoler på et nummer, sjekk [Twilios SMS-retningslinjer](https://www.twilio.com/en-us/guidelines/sms) for hvert land du sender til.

### En konto bare for SMS, eller bare for anrop

En konto du bare bruker til SMS, eller bare til anrop, trenger ikke noe nummer for det andre. Velg det under **Bruk denne kontoen til**, så ber skjemaet bare om numrene som det valget trenger:

| Valg | Numre det trenger | Hva den aldri sender |
| --- | --- | --- |
| **Anrop og SMS** | **Twilio primært telefonnummer** | Ingenting |
| **Bare SMS** | **Twilio SMS-telefonnumre** | Anrop |
| **Bare anrop** | **Twilio primært telefonnummer** | SMS |

Et prosjekt har en standard for SMS og en standard for anrop, og en konfigurasjon er standard for det den sender. I radmenyen til en konfigurasjon gjør **Angi som prosjektstandard for SMS** eller **Angi som prosjektstandard for anrop** den til standard for det den sender, og lar den andre standarden være som den er, så en konfigurasjon satt til **Bare SMS** og en satt til **Bare anrop** kan begge være standard. En konfigurasjon satt til **Anrop og SMS** tar begge deler. Kolonnen **Prosjektstandard** viser hva hver konfigurasjon er standard for, og **Slutt å bruke som prosjektstandard** i radmenyen avslutter det.

Det ingen standard sender, går ut slik det ville gjort uten en konfigurasjon: så lenge den eneste standarden er satt til **Bare SMS**, går anrop til prosjektets medlemmer gjennom konfigurasjonen for hele installasjonen. Kan ingen konfigurasjon sende en melding, står det i meldingens logg at prosjektets konfigurasjon ikke brukes til den, og hvem som kan endre det.

Statussider tilbyr bare konfigurasjonene som sender SMS, og **Send test-SMS** og **Send testanrop** vises bare for det en konfigurasjon sender. Alle eksisterende konfigurasjoner er som før satt til **Anrop og SMS**. Gjennom API-et og Terraform er valget feltet `usedFor`, og en konfigurasjon uten numrene valget trenger, blir avvist.

### Stemmen anropene bruker

Anrop bruker stemmen Twilio-kontoen din har som standard: Twilios gratis Basic-stemme, med mindre du har valgt en annen i Twilio Console. Twilio sier at Basic-stemmene ikke er ment for produksjon, så hver konto kan i stedet bruke en av disse nevrale stemmene. For kontoen for hele installasjonen velger du den i kortet **Stemme for anrop** på **Admin Dashboard > Innstillinger > Anrop og SMS**, og for en prosjektkonfigurasjon i **Stemme for anrop** under **Flere felt**. For å angi stemmen for kontoen for hele installasjonen fra kode bruker du `GLOBAL_TWILIO_CALL_VOICE` (`twilio.callVoice` med Helm): se [Angi kontoen for hele installasjonen med miljøvariabler](#angi-kontoen-for-hele-installasjonen-med-miljøvariabler).

| Stemme | Laget av | Hvordan den høres ut |
| --- | --- | --- |
| `Polly.Joanna-Neural` | Amazon Polly | Amerikansk engelsk, kvinnelig stemme |
| `Polly.Matthew-Neural` | Amazon Polly | Amerikansk engelsk, mannlig stemme |
| `Polly.Amy-Neural` | Amazon Polly | Britisk engelsk, kvinnelig stemme |
| `Polly.Brian-Neural` | Amazon Polly | Britisk engelsk, mannlig stemme |
| `Google.en-US-Neural2-F` | Google | Amerikansk engelsk, kvinnelig stemme |
| `Google.en-US-Neural2-J` | Google | Amerikansk engelsk, mannlig stemme |

Alle anrop gjennom kontoen bruker den stemmen: vaktvarslinger og svaret på tasten du trykker på, meldingen som legges igjen i taleposten, bekreftelseskoder, **Send testanrop** og hilsenene i en policy for innkommende anrop. Med disse stemmene staves et nummer som `INC-42` med SSML, som høres mer naturlig ut enn bokstavene med mellomrom som andre stemmer får. Twilio tar betalt for disse stemmene på kontoen som ringer: $0.0032 per 100 tegn i november 2026, under 3 amerikanske cent per varslingsanrop på alle språk. Se [Twilios priser for taleanrop](https://www.twilio.com/en-us/voice/pricing/us). La feltet **Stemme for anrop** stå tomt for å beholde kontoens standardstemme. Gjennom API-et og Terraform er stemmen feltet `twilioCallVoice`, og en stemme som ikke står i tabellen, blir avvist.

#### Anrop på andre språk

Et vaktanrop til noen som bruker OneUptime på et annet språk, er på det språket når kontoen bruker en av stemmene ovenfor: ordene er skrevet på språket, og en stemme på språket sier dem, en kvinnestemme hvis kontoen bruker en kvinnestemme, og en mannsstemme hvis den bruker en mannsstemme. Oppfordringen til å trykke, detaljene som gjentas når ingen tast trykkes, svaret på en feil tast og svarene på tastene er alle på språket, og tastene forblir 1 og 2. Dette er stemmene, fra Twilios liste over nevrale stemmer, sjekket 27. november 2026; de koster det samme som stemmene ovenfor:

| Språk | Kvinnestemme | Mannsstemme |
| --- | --- | --- |
| Tysk | `Polly.Vicki-Neural` | `Polly.Daniel-Neural` |
| Fransk | `Polly.Lea-Neural` | `Polly.Remi-Neural` |
| Spansk | `Polly.Lucia-Neural` | `Polly.Sergio-Neural` |
| Italiensk | `Polly.Bianca-Neural` | `Polly.Adriano-Neural` |
| Portugisisk | `Polly.Camila-Neural` | `Polly.Thiago-Neural` |
| Nederlandsk | `Polly.Laura-Neural` | `Google.nl-NL-Wavenet-G` |
| Dansk | `Polly.Sofie-Neural` | `Google.da-DK-Wavenet-G` |
| Norsk | `Polly.Ida-Neural` | `Google.nb-NO-Wavenet-G` |
| Svensk | `Polly.Elin-Neural` | `Google.sv-SE-Wavenet-G` |
| Russisk | `Google.ru-RU-Wavenet-A` | `Google.ru-RU-Wavenet-B` |
| Japansk | `Polly.Kazuha-Neural` | `Polly.Takumi-Neural` |
| Koreansk | `Polly.Seoyeon-Neural` | `Google.ko-KR-Neural2-C` |
| Forenklet kinesisk | `Polly.Zhiyu-Neural` | `Google.cmn-CN-Wavenet-B` |
| Tradisjonell kinesisk | `Google.cmn-TW-Wavenet-A` | `Google.cmn-TW-Wavenet-B` |
| Hindi | `Polly.Kajal-Neural` | `Google.hi-IN-Neural2-B` |
| Arabisk | `Google.ar-XA-Wavenet-A` | `Google.ar-XA-Wavenet-B` |
| Persisk | Ingen: anrop er på engelsk | Ingen: anrop er på engelsk |

Verken Amazon Polly eller Google har en persisk stemme, så et anrop til noen som bruker OneUptime på persisk, er på engelsk, som alle anrop gjennom en konto som beholder standardstemmen sin, som bare snakker engelsk. Loggen til et anrop tar vare på det anropet sa, på språket det sa det på. Anropet som bekrefter et telefonnummer, er også på språket til personen som nummeret tilhører: det sier koden sin ett siffer om gangen, med en pause mellom sifrene, tre ganger. Det samme gjelder **Send testanrop** og testanropet på **Admin Dashboard > Innstillinger > Anrop og SMS**, på språket til personen som sender dem. Hilsenene i en policy for innkommende anrop sies på språket teamet sier at de er skrevet på, av språkets stemme av samme slag som kontoens: se [Meldinger på ditt språk](/docs/on-call/incoming-call-policy#meldinger-på-ditt-språk). Gjennom din egen [SMS- og anropsgateway](/docs/self-hosted/sms-and-call-gateway) får et anrop ordene sine på engelsk og på personens språk, persisk medregnet, og gatewayen din velger stemmen.

#### Prosjekter som velger sin egen stemme

På en selvhostet installasjon kan en hovedadministrator la hvert prosjekt velge stemmen for anropene sine gjennom kontoen for hele installasjonen: slå på **La prosjekter velge stemmen for anropene sine** i kortet **Prosjektenes stemmer** på **Admin Dashboard > Innstillinger > Anrop og SMS**. En **Prosjekteier** eller **Prosjektadministrator** velger den deretter i kortet **Stemme for anrop** under **Flere innstillinger** på **Prosjektinnstillinger > Varslinger > Varslingskanaler**, og et prosjekt som ikke velger noen, bruker installasjonens stemme. Twilio tar betalt for hvert prosjekts stemme på kontoen for hele installasjonen, så bryteren starter slått av, og slår du den av, bruker alle prosjekter installasjonens stemme igjen. OneUptime Cloud tilbyr ikke dette: velg en stemme med en egen prosjektkonfigurasjon. Gjennom API-et er stemmen prosjektets felt `callVoice`, som avvises så lenge bryteren er slått av. For å angi bryteren fra kode setter du `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` (`twilio.letProjectsChooseCallVoice` med Helm) til `true` eller `false`: så lenge den er angitt, vises bryteren låst, med variabelens navn, og kan bare endres der.

### Talepost ved vaktanrop

For Twilio er et anrop som taleposten svarer på, besvart, akkurat som et anrop en person svarer på. Derfor spør hvert vaktanrop Twilio i bakgrunnen om en person eller taleposten svarte, med [telefonsvarergjenkjenning](https://www.twilio.com/docs/voice/answering-machine-detection): Den som svarer, hører varslingen med en gang. Et anrop som taleposten svarer på, regnes som ubesvart, akkurat som et anrop som ringer ut, og varslingen fortsetter som for et tapt anrop. Så snart hilsenen er ferdig, legger OneUptime igjen en kort melding med det anropet sa. Loggen til anropet sier om en melding ble lagt igjen, og det gjør også hendelsens feed: "Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3. It went to voicemail, and a message was left."

Twilio tar betalt for telefonsvarergjenkjenning for hvert besvarte anrop det sjekker, på kontoen som ringer: kontoen for hele installasjonen eller prosjektets egen konfigurasjon. Den er slått på for alle prosjekter. Slå av **Talepost ved vaktanrop** under **Flere innstillinger** på **Prosjektinnstillinger > Varslinger > Varslingskanaler** for å slå den av: Et anrop som taleposten svarer på, regnes da som besvart, som før. **Send testanrop** og innkommende anrop sjekkes aldri. Akkurat som anropsresultater trenger den at Twilio kan nå serveren din: se neste avsnitt.

## 3. Konfigurer nettverkstilgang

Sending fungerer med bare utgående tilgang. Leveringsoppdateringer, anropsresultater, bekreftelse med tastene og innkommende anrop krever at Twilio når serveren din.

```mermaid title="Utgående sending, innkommende tilbakekall"
sequenceDiagram
    participant O as OneUptime
    participant T as Twilio
    participant P as Telefonen til<br/>den som svarer
    O->>T: Sender en SMS eller<br/>starter et anrop
    T->>P: SMS eller taleanrop
    T-->>O: Tilbakekall med<br/>leveringsstatus for SMS
    P->>T: Trykker 1 for å bekrefte
    T-->>O: Tilbakekall med<br/>tasteinndata
```

En privat installasjon trenger DNS-oppslag og utgående HTTPS over TCP 443 til Twilio for å sende SMS og anrop. Twilio anbefaler å tillate utgående HTTPS til `*.twilio.com`, fordi API-adressene er dynamiske; se [Twilios IP-adresser](https://help.twilio.com/articles/115015934048-All-About-Twilio-IP-Addresses). Bruk dette på utgående trafikk fra arbeidslasten til OneUptime-applikasjonen, også Kubernetes-NetworkPolicies og eksterne brannmurer.

Innkommende tilgang avhenger av funksjonen:

| Funksjon | Må Twilio nå OneUptime? |
| --- | --- |
| Sending av SMS | Nei. Oppdateringer av leveringsstatus trenger likevel et tilbakekall. |
| Et enkelt testanrop med tale | Nei. OneUptime sender de talte instruksjonene med i den utgående API-forespørselen. |
| Vite om et vaktanrop ble besvart | Ja. Twilio melder hvordan hvert anrop endte, og om en person eller taleposten svarte, slik at hendelsens feed kan si når noen ikke svarte. Anrop går ut også uten dette. |
| Trykke 1 for å bekrefte et vaktvarsel | Ja. Twilio sender tasteinndataene til OneUptime. |
| Policyer for innkommende anrop | Ja. Twilio henter anropsinstruksjoner og rapporterer resultatene av oppringingen. |

Dette er de eksterne stiene gjennom OneUptimes Nginx-gateway. Plassholderne er forskjellige for hver varsling:

| Metode | Sti | Formål |
| --- | --- | --- |
| POST | `/notification/sms/status-callback/:smsLogId/:token` | Leveringsstatus for SMS |
| POST | `/notification/call/status-callback/:callLogId/:token` | Anropsresultat |
| POST | `/notification/call/amd-callback/:callLogId/:token` | Om en person eller taleposten svarte på et vaktanrop |
| POST | `/api/user-notification-log-timeline/call/gather-input/:itemId?token=...` | Bekreftelse med tastene |
| POST | `/notification/incoming-call/voice` | Valgfrie instruksjoner for innkommende anrop |
| POST | `/notification/incoming-call/dial-status/:callLogId/:callLogItemId` | Valgfrie resultater av ruting av innkommende anrop |
| POST | `/notification/incoming-call/ended` | Valgfri slutt på et innkommende anrop |

OneUptime genererer URL-ene for SMS, anropsresultater og bekreftelse automatisk. Ikke erstatt tokenene deres med en fast webhook-URL. For innkommende anrop følger du [policyer for innkommende anrop](/docs/on-call/incoming-call-policy), som konfigurerer webhooken til nummeret når du knytter til et nummer.

Twilio krever [offentlig tilgjengelige webhook-URL-er](https://www.twilio.com/docs/usage/webhooks/webhooks-overview). Bruk et offentlig klarert TLS-sertifikat, og bevar den opprinnelige verten, protokollen, stien, spørringsparameterne, kroppen og headeren `X-Twilio-Signature` gjennom proxyer. Hvert tilbakekall i tabellen sjekker Twilios signatur, laget med Auth Token for Twilio-kontoen som sendte SMS-en eller ringte anropet: prosjektets Twilio-konfigurasjon eller kontoen for hele installasjonen. Tilbakekallene for SMS-levering, anropsresultat og talepost sjekker også tokenet i URL-en sin, og bekreftelse med tastene det signerte tokenet i spørringen sin: signaturen viser at en forespørsel kommer fra Twilio, og tokenet hvilken SMS eller hvilket anrop den gjelder. Et tilbakekall med en signatur som ikke stemmer, avvises med 403 og endrer ingenting. Ikke vis tokener i delte logger eller skjermbilder. Se [Twilios webhook-sikkerhet](https://www.twilio.com/docs/usage/webhooks/webhooks-security).

> [!IMPORTANT]
> Twilio signerer nøyaktig den URL-en det kaller og hver parameter det sender, så OneUptime avviser et tilbakekall som en proxy har endret underveis, og da slutter SMS-leveringsstatuser, anropsresultater og bekreftelse med tastene å bli oppdatert. Sjekk at hver proxy mellom Twilio og OneUptime sender stien, spørringsstrengen, kroppen og headeren `X-Twilio-Signature` uendret videre, uten omdirigering. OneUptime sjekker signaturen mot URL-en som `HOST` og `HTTP_PROTOCOL` gir, og mot den som forespørselens headere `Host`, `X-Forwarded-Host` og `X-Forwarded-Proto` oppgir, så det holder at én av dem er den offentlige URL-en Twilio kalte. Når OneUptime avviser et tilbakekall, har serverens logg en linje der meldingen begynner med `Twilio callback refused` og forteller hvorfor, uten tokenene eller Auth Token, på alle loggnivåer med mindre loggingen er slått av. Hver type tilbakekall får høyst én slik linje i minuttet, med hvor mange av den typen som ble avvist, så en proxy som ødelegger hvert tilbakekall, ikke oversvømmer loggen.

OneUptime-tilstand i Admin Dashboard sier fra når tilbakekallene fra Twilio avvises eller ikke kommer frem, og det samme gjør doctor-kommandoen. «Tilbakekall fra Twilio avvist» er ett funn for hver type tilbakekall OneUptime avviste det siste døgnet: tastetrykk, anropsstatuser, rapporter om telefonsvarer eller leveringsstatuser for SMS. Det sier hvor mange som ble avvist, når det siste var og hvorfor, uten tokenene eller Auth Token, og det forsvinner et døgn etter den siste avvisningen: Et tilbakekall av den typen som er godtatt siden, fjerner det ikke, siden ett prosjekts tilbakekall fortsatt kan avvises mens andres går gjennom. «Tilbakekall fra Twilio når ikke denne serveren» sier at 10 eller flere SMS-er og anrop sendt gjennom Twilio det siste døgnet har ventet mer enn 30 minutter på statusen sin, og at ingen tilbakekall kom etter at den nyeste av dem ble sendt: SMS-ene står på Sender og anropene på Ringer. Det forsvinner når tilbakekallene kommer igjen. Hvert av dem er en advarsel, og noe som må rettes så lenge vaktanrop går ut gjennom Twilio, siden det da ikke virker å trykke 1 for å bekrefte. Et avvist tastetrykk må alltid rettes: Det var en vakthavende som bekreftet. Avviste tilbakekall peker mot en proxy som endrer dem, eller mot at verten, protokollen eller Auth Token endret seg mellom en sending og tilbakekallene, slik merknaden ovenfor sier. Tilbakekall som aldri kommer, peker mot en server Twilio ikke kan nå: Publiser den slik neste del viser. Støttepakken inneholder tallene, for hver type tilbakekall, og hvor mange SMS-er og anrop som fortsatt venter.

### Publiser tilbakekall fra en privat installasjon

:::steps
1. Publiser DNS for OneUptime-vertsnavnet ditt, for eksempel `oneuptime.example.com`, slik at det peker på en reverse proxy eller lastbalanserer som kan nås fra internett. Tillat innkommende TCP 443, og konfigurer et offentlig klarert sertifikat med full kjede. En privat IP, DNS som bare virker internt, eller en administrators VPN-tilkobling gir ikke Twilio tilgang.
2. Gi gatewayen en nettverksrute til OneUptimes private ingress, direkte eller gjennom ditt eget site-to-site-VPN eller private link. Tillat tjenestens upstream-port. En Kubernetes-tjeneste av typen `ClusterIP` trenger en tilgjengelig ingress eller en annen rute fra gatewayen. Hold databaser og andre interne tjenester private.
3. Publiser bare tilbakekallsstiene fra tabellen ovenfor som du bruker. Send dem videre gjennom OneUptimes Nginx-gateway, som knytter det eksterne prefikset `/notification` til applikasjonen. Behold `/api` på ruten for bekreftelse med tastene. Bevar HTTP-metoden og forespørselsdataene; ikke omdiriger til en annen URL. Bevar den offentlige `Host`, og angi klarerte videresendingsheadere for den offentlige verten og HTTPS-skjemaet på proxyen din.
4. Unnta disse rutene fra nettleser-SSO, CAPTCHA og påloggingssider i proxyen. La OneUptimes autentisering av tilbakekall være slått på. Begrens tilgangen til den private opprinnelsen til gatewayen og autoriserte interne klienter.
5. Angi `HOST=oneuptime.example.com` og `HTTP_PROTOCOL=https` i `config.env` for Docker Compose, eller `host: oneuptime.example.com` og `httpProtocol: https` i Helm-values. Ta i bruk endringen i installasjonen, og vent til applikasjonen har startet på nytt. Disse innstillingene lager URL-er; de oppretter ikke DNS, sertifikater eller brannmurregler. OneUptime har ingen egen innstilling for et vertsnavn for Twilio-tilbakekall. Hvis vertsnavnet endres, oppdaterer du også webhooken på eksisterende Twilio-telefonnumre.
:::

Dashbordet kan bli værende på en privat ingress: Med delt DNS slår ansatte opp det samme vertsnavnet til den ingressen gjennom bedriftsnettverket eller VPN, mens Twilio slår det opp til gatewayen. Lever et sertifikat som er gyldig for vertsnavnet, begge veier. OneUptimes [innstillinger for tilgang til private nettverk](/docs/self-hosted/private-network-access) styrer utgående forespørsler til interne tjenester; `ALLOW_PRIVATE_NETWORK_WEBHOOKS` publiserer ikke et innkommende endepunkt.

### IP-begrensninger og installasjoner uten innkommende tilgang

De vanlige kildeadressene for Twilios webhooker endres, så ikke bruk SIP- eller medie-IP-områder som tillatelsesliste for tilbakekall. Kvalifiserte Twilio-utgaver tilbyr [Static Proxy for Webhooks](https://www.twilio.com/docs/iam/twilio-editions/twilio-static-proxy). Bekreft at utgaven din er kvalifisert, og hvilke produkter som støttes, og konfigurer brannmuren med områdene Twilio publiserer nå; fortsett å validere tilbakekall også når du bruker det.

> [!WARNING]
> Hvis en policy forbyr innkommende tilkoblinger, kan sending av SMS og enkel innebygd taleavspilling fungere med utgående HTTPS. Oppdateringer av SMS-levering, anropsresultater, bekreftelse med tastene og ruting av innkommende anrop fungerer ikke uten tilgjengelige tilbakekall. En helt frakoblet installasjon kan ikke bruke Twilio.

For utvikling beskriver Twilios [veiledning for testing av webhooker](https://www.twilio.com/docs/usage/webhooks/webhook-testing) bruk av en offentlig tunnel: Send den videre til en proxy som bare tillater de nødvendige rutene, konfigurer vertsnavnet du får, som ovenfor, og stopp tunnelen etter testingen. En tunnel åpner likevel for innkommende tilgang.

## 4. Test levering og tilbakekall hver for seg

:::steps
1. Kontroller fra utsiden av bedriftsnettverket og VPN at vertsnavnet for tilbakekall slås opp til den offentlige gatewayen og leverer et gyldig TLS-sertifikat. En GET fra nettleseren tester ikke disse POST-tilbakekallene.
2. Bruk **Send test-SMS** og **Send testanrop** på prosjektets Twilio-konfigurasjon. Bekreft at meldingen kommer fram på mottakertelefonen. Begge krever tillatelse til å legge til Twilio-konfigurasjoner: **Prosjekteier**, **Prosjektadministrator** eller **Create Call and SMS** og **Read Call and SMS** i en egendefinert rolle. Én person kan sende 20 tester i timen, testtilkallinger medregnet.
3. Sett opp brukerens bekreftede SMS- eller anropskontakt og varslingsregler, og utløs så et kontrollert vaktvarsel. Trykk 1, og bekreft kvitteringen i OneUptime. Hvis du bruker policyer for innkommende anrop, ringer du det konfigurerte nummeret og sjekker rutingen og anropsloggen.
4. Bekreft leveringsstatusen for SMS i OneUptime, under [Varslingslogger](/docs/notifications/notification-logs), og i Twilios meldingslogger. En godtatt sending beviser ikke levering; [Twilio rapporterer senere statusendringer gjennom tilbakekall](https://www.twilio.com/docs/messaging/guides/track-outbound-message-status).
:::

For kontoen for hele installasjonen venter test-SMS-en på siden Serveroppsett i Admin Dashboard i opptil 20 sekunder på at Twilio sier hvordan SMS-en endte. Den sier at SMS-en ble levert, eller at den ikke ble det, og hvorfor: for eksempel Twilio-feil 30034 når avsendernummeret ikke er registrert for A2P 10DLC, som amerikanske operatører krever. Når Twilio ikke sier noe innen den tiden, sier den at Twilio godtok SMS-en, som før.

Admin Dashboard følger også med på hva tilbakekallene fra Twilio sier om SMS-ene og anropene til kontoen for hele installasjonen etter at Twilio godtok dem. Den sier at SMS feiler når fem av dem ender som ikke levert innen en time av en årsak som ligger hos avsendernummeret eller kontoen, for eksempel 30034, eller når de ender som ikke levert uten klar årsak til tre eller flere numre. Årsaken gir Twilios feilkode og hva den betyr: for 30034 registrerer du avsendernummeret for A2P 10DLC i Twilio Console. Én telefon som er av eller ikke kan motta SMS, teller ikke. SMS regnes som fungerende igjen så snart en SMS fra det nummeret blir levert: SMS-er som Twilio fortsetter å godta, avslutter det ikke. Når operatørene der SMS-ene skulle, avviste dem, som ved 30034, må den leverte SMS-en gå til et nummer med samme landskode, for eksempel +1 for USA og Canada: en SMS levert til et annet land avslutter det ikke. SMS og anrop gjennom et prosjekts egen Twilio-konfigurasjon endrer aldri det Admin Dashboard sier. Én gang om dagen, og innen fem minutter etter at innstillingene er lagret, leser OneUptime også kontoen for hele installasjonen fra Twilio, uten å sende noe. Når Twilio avviser Account SID og Auth Token (Twilio-feil 20003), eller sier at kontoen er suspendert eller stengt, regnes SMS og anrop som feilende med Twilios egne ord til en senere sjekk eller SMS går gjennom, og siden Serveroppsett sier når påloggingsinformasjonen sist ble sjekket.

| Symptom | Hvor du ser |
| --- | --- |
| Ingenting blir sendt | Påloggingsinformasjon, nummerets funksjoner, kontoens begrensninger og den utgående tilkoblingen. |
| Twilio avviser SMS med feil 21606 | Nummeret kan ikke sende SMS. Legg til et som kan, under **Twilio SMS-telefonnumre**: se [Egne numre for anrop og SMS](#egne-numre-for-anrop-og-sms). |
| Anrop eller SMS går gjennom en annen konto enn prosjektets | Ingen konfigurasjon er prosjektets standard for dem: kolonnen **Prosjektstandard** viser hva hver konfigurasjon er standard for. Se [En konto bare for SMS, eller bare for anrop](#en-konto-bare-for-sms-eller-bare-for-anrop). |
| SMS-en eller anropet kommer fram, men statusen eller bekreftelsen oppdateres ikke | URL-en for tilbakekall og loggene fra den offentlige ingressen. Twilios [veiledning om feil ved HTTP-henting](https://www.twilio.com/docs/api/errors/11200) hjelper med tilbakekall som ikke kan nås, TLS-problemer og HTTP-feil. En 403 betyr at OneUptime avviste tilbakekallet: serverens logg forteller hvorfor, i en linje der meldingen begynner med `Twilio callback refused`, høyst én gang i minuttet for hver type tilbakekall. OneUptime-tilstand i Admin Dashboard sier fra når tilbakekall avvises eller ikke kommer frem. |

Et vellykket testanrop alene beviser ikke at tilbakekall kan nås.

### Når en prosjektkonfigurasjon slutter å sende

SMS og anrop til medlemmene i et prosjekt går gjennom standardkonfigurasjonen og faller aldri tilbake på kontoen for hele installasjonen, så en konfigurasjon der Twilio-kontoen avviser dem, for eksempel etter at **Auth Token** ble rotert eller kontoen ble suspendert, stopper dem. OneUptime tar vare på hvordan meldingene som ble sendt gjennom hver prosjektkonfigurasjon, gikk, og sier fra når den slutter å virke:

- Kolonnen **Status** i tabellen **Twilio-konfigurasjon** sier **Feiler**, siden når og hva som stoppet: SMS, anrop eller begge. For en Twilio-feil OneUptime kjenner, sier den hva feilen betyr og hva du skal gjøre, og Twilios egne ord og feilkode står under **Detaljer**. Bare en **Prosjekteier**, en **Prosjektadministrator** eller noen med **Read Call and SMS** i en egendefinert rolle ser kolonnen.
- **Oppsettets helse** viser konfigurasjonen under **Varsler kommer ikke frem**, og **Åpne Twilio-konfigurasjon** åpner tabellen.
- Prosjekteierne får én e-post hver gang den begynner å feile.
- Panelene som sier om tilkallinger kan nå prosjektets medlemmer via SMS eller anrop, for eksempel det veiledede vaktoppsettet, sier at de ikke kan det, også på OneUptime Cloud.

En avvisning av én mottaker, for eksempel et nummer som ikke finnes (Twilio-feil 21211), sier ingenting om konfigurasjonen og lar den være som den er. At Twilio ber om å senke farten, en feil hos Twilio eller ikke noe svar fra Twilio i det hele tatt markerer den som feilende først når det har vart i 15 minutter. Den neste SMS-en eller det neste anropet som går ut gjennom den, en test inkludert, fjerner alt dette, og det samme gjør det å lagre kontoen, Auth Token, numrene eller hva den brukes til.

## 5. Bekreft teammedlemmenes telefonnumre

Når du legger til et telefonnummer for SMS eller anrop, sendes bekreftelseskoden med en gang, og bekreftelsesdialogen åpnes. Den viser når koden ble sendt og hvor lenge den gjelder, og sender en ny kode på forespørsel, høyst én gang i minuttet. Ingenting må sendes på nytt før du bekrefter.

Når ingen kode kan sendes, sier dialogen hvorfor i stedet for å påstå at en kode er sendt: for eksempel at ingen Twilio-konto er satt opp, så lenge det verken finnes en standardkonfigurasjon for prosjektet eller konfigurasjonen for hele installasjonen ovenfor. Et nummer der den første koden ikke kan sendes, legges ikke til, og skjemaet viser årsaken, for eksempel at Twilio avviser et mottakerland.

Et nummer som er bekreftet for SMS, er også bekreftet for anrop, uten en ny kode. Bekreftelse via anrop bekrefter ikke SMS, fordi et nummer som tar imot anrop, som en fasttelefon, ikke alltid kan motta tekstmeldinger. Hvis Twilio godtar en kode som aldri kommer fram, viser prosjektets SMS-logg leveringsstatusen.

SMS-en med koden er på språket personen bruker OneUptime på, som anropet, med koden til slutt som vanlige sifre. Den får plass i én SMS på alle språk: en som er skrevet med latinske bokstaver, sendes i GSM-7-alfabetet, så noen få aksenter, som spanskens ó, utelates, og en på en annen skrift, som russisk eller japansk, i Unicode.

En hovedadministrator kan la en tilkalling nå et nummer for SMS eller anrop som en **Prosjekteier** eller **Prosjektadministrator** har lagt til for en kollega, før eieren bekrefter det: slå på **Tillat varsling til administrator-lagte telefonnumre før bekreftelse** i kortet **Bekreftelse av administrator-lagte telefonnumre** under **Flere innstillinger** på **Admin Dashboard > Innstillinger > Anrop og SMS**. Det sendes da ingen kode når et slikt nummer legges til, og det kan uten å vente komme på et trinn i personens Slik når man meg, merket som ikke bekreftet til personen bekrefter det: se [Reglene til en kollega](/docs/notifications/on-call-rules#reglene-til-en-kollega). Bryteren starter slått av, og mens den er av, når en tilkalling et nummer først når eieren har bekreftet det. OneUptime Cloud tilbyr ikke dette.

## Neste steg

:::cards
- [Policy for innkommende anrop](/docs/on-call/incoming-call-policy): La innringere nå vaktingeniørene dine via et Twilio-nummer.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Bestem hvem som varsles på hvert nivå, via SMS, anrop eller en annen metode.
- [SMS- og anropsgateway](/docs/self-hosted/sms-and-call-gateway): Send SMS og anrop gjennom din egen leverandør i stedet for Twilio.
- [SMTP](/docs/emails/smtp): Send også e-post gjennom din egen e-postserver.
- [Tilgang til private nettverk](/docs/self-hosted/private-network-access): La arbeidsflyter og webhooker nå interne verktøy.
- [Målinger for varslingslevering](/docs/self-hosted/notification-delivery-metrics): Mål hvor mange SMS-er og anrop som når Twilio og telefonen.
:::
