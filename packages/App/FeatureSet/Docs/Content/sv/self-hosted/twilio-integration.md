# Twilio-integration

En egenvärdad OneUptime skickar SMS- och röstlarm via ditt eget Twilio-konto, och du betalar Twilio direkt. Twilio-uppgifterna sparar du i OneUptimes dashboard, för ett projekt eller för hela installationen. En installation som distribueras från kod kan i stället ange kontot för hela installationen med miljövariabler, som Helm-charten och Docker Compose skickar vidare: se [Ange kontot för hela installationen med miljövariabler](#ange-kontot-för-hela-installationen-med-miljövariabler).

> [!NOTE]
> En gammal migrering importerade `TWILIO_ACCOUNT_SID`, `TWILIO_AUTH_TOKEN` och `TWILIO_PHONE_NUMBER` en gång; att ändra de variablerna uppdaterar inte uppgifterna i en befintlig installation. Det gör `GLOBAL_TWILIO_`-variablerna nedan.

:::cards
- [Förbered ditt Twilio-konto](#1-förbered-ditt-twilio-konto): Autentiseringsuppgifter, ett telefonnummer och kontots gränser.
- [Spara autentiseringsuppgifterna](#2-spara-autentiseringsuppgifterna-i-oneuptime): För ett projekt, eller för hela installationen.
- [Konfigurera nätverksåtkomst](#3-konfigurera-nätverksåtkomst): Vad Twilio måste nå på din server, och när.
- [Verifiera telefonnummer](#5-verifiera-teammedlemmarnas-telefonnummer): Hur teammedlemmarnas nummer verifieras.
:::

## 1. Förbered ditt Twilio-konto

:::steps
### Kopiera dina autentiseringsuppgifter

Öppna [Twilio Console](https://console.twilio.com/) och kopiera ditt **Account SID** och din **Auth Token**.

### Skaffa ett telefonnummer

Skaffa ett Twilio-telefonnummer med de SMS- och/eller röstfunktioner du behöver; Twilio Console visar vad varje nummer kan. Använd formatet E.164 med landskod för avsändar- och mottagarnummer. Där inget nummer klarar båda skaffar du ett för samtal och ett för SMS: se [Separata nummer för samtal och SMS](#separata-nummer-för-samtal-och-sms).

### Kontrollera kontots gränser

Kontrollera kontots saldo, behörigheterna för mottagarländer och de krav på registrering av avsändare som gäller. Testkonton har begränsningar för mottagare, geografi och annat som kan hindra riktiga larm från OneUptime att fungera; läs [Twilios dokumentation om konton och provperioden](https://www.twilio.com/docs/usage/tutorials/how-to-use-your-free-trial-account) innan du testar. Använd ett uppgraderat konto i produktion.
:::

## 2. Spara autentiseringsuppgifterna i OneUptime

Spara autentiseringsuppgifterna för ett projekt, eller en gång för hela installationen:

| | Projektkonfiguration | Konfiguration för hela installationen |
| --- | --- | --- |
| Var | Kortet **Twilio-konfiguration** under **Fler inställningar** på **Projektinställningar > Aviseringar > Aviseringskanaler** | **Admin Dashboard > Inställningar > Samtal och SMS** |
| Vem kan ange den | **Projektägare**, **Projektadministratör** eller **Create Call and SMS** i en anpassad roll | En master admin |
| Vem kan läsa dess Auth Token | **Projektägare**, **Projektadministratör** eller **Read Call and SMS** i en anpassad roll. Andra som ser konfigurationen ser resten av den; token lagras krypterad | En master admin |
| Används för | SMS till projektets medlemmar så länge den är projektstandard för SMS, samtal till dem så länge den är projektstandard för samtal, de statussidor den är tilldelad och de policyer för inkommande samtal som använder den | SMS och samtal till medlemmarna i alla projekt som saknar standardkonfiguration för dem |

Så lägger du till en projektkonfiguration:

:::steps
1. Gå till **Projektinställningar > Aviseringar > Aviseringskanaler** och öppna **Fler inställningar**.
2. Välj **Skapa Twilio-konfiguration** i **Twilio-konfiguration**.
3. Ange ett namn och välj under **Använd det här kontot för** vad kontot skickar: **Samtal och SMS**, **Endast SMS** eller **Endast samtal**. Ange sedan **Twilio-konto-SID**, **Twilio-autentiseringstoken** och det nummer som valet ber om: **Twilio primärt telefonnummer** för samtal, eller **Twilio SMS-telefonnummer** för **Endast SMS**. Under **Fler fält** kan du också ange kommaseparerade **Twilio sekundära telefonnummer** för andra länder, och **Twilio SMS-telefonnummer** om dina nummer inte kan skicka SMS.
4. **Ange som projektstandard** är påslaget för projektets första konfiguration, så SMS och samtal till projektets medlemmar, även jouraviseringar, går genom den så fort du sparar. Stäng av det om kontot bara är till för statussidor eller inkommande samtal. En senare konfiguration börjar med reglaget avstängt: slå på det, eller välj **Ange som projektstandard** i konfigurationens radmeny, för att flytta de meddelandena dit. En API-begäran som utelämnar `isProjectDefault` behandlas på samma sätt. För en konfiguration som bara skulle ta SMS:en eller bara samtalen säger menyn vilka: **Ange som projektstandard för SMS** eller **Ange som projektstandard för samtal**.
5. Spara. Ett projekt har en standard för SMS och en för samtal, så en konfiguration inställd på **Endast SMS** och en inställd på **Endast samtal** kan båda vara standard: se [Ett konto endast för SMS, eller endast för samtal](#ett-konto-endast-för-sms-eller-endast-för-samtal). Statussidor använder den konfiguration som uttryckligen har tilldelats varje statussida.

> [!IMPORTANT]
> **SMS** och **Telefonsamtal** är avstängda från början i varje projekt, och så länge de är avstängda kan ingen i projektet lägga till ett telefonnummer för dem. En Projektägare, en **Faktureringsadministratör** eller någon med **Manage Billing** slår på dem i kortet **Aviseringskanaler** på samma sida.
:::

För en standard som gäller hela installationen kan en administratör i stället öppna **Admin Dashboard > Inställningar > Samtal och SMS**, välja vad kontot skickar, redigera Twilio-uppgifterna och telefonnumren och spara. Medlemmarnas aviseringar använder den här globala konfigurationen när deras projekt saknar standard. Håll Auth Token hemlig.

### Ange kontot för hela installationen med miljövariabler

En ny installation kan starta med SMS och samtal som fungerar, utan något att ställa in för hand: ange kontot för hela installationen med miljövariabler, från Terraform eller det som annars distribuerar OneUptime. Så snart `GLOBAL_TWILIO_ACCOUNT_SID` är angiven är kontot det som variablerna beskriver. Kontot som är sparat i **Admin Dashboard > Inställningar > Samtal och SMS** används inte, och den sidan visar det här kontot skrivskyddat, varje fält med variabeln som anger det. Lämna `GLOBAL_TWILIO_ACCOUNT_SID` tom för att i stället ställa in kontot i Admin Dashboard. Projektkonfigurationer påverkas inte.

| Variabel | Helm-värde | Vad den innehåller |
| --- | --- | --- |
| `GLOBAL_TWILIO_ACCOUNT_SID` | `twilio.accountSid` | Account SID. Först när den är angiven läser OneUptime de andra variablerna |
| `GLOBAL_TWILIO_AUTH_TOKEN` | `twilio.authToken`, eller en Secret som anges i `twilio.existingSecret.name` | Auth Token |
| `GLOBAL_TWILIO_USED_FOR` | `twilio.usedFor` | `calls-and-sms` (även när den är tom), `sms-only` eller `calls-only` |
| `GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER` | `twilio.primaryPhoneNumber` | Numret som samtal går ut från, med landskod. Behövs inte för `sms-only` |
| `GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS` | `twilio.secondaryPhoneNumbers` | Valfritt, kommaseparerat: nummer som används i stället för det primära för mottagare i sitt land |
| `GLOBAL_TWILIO_SMS_PHONE_NUMBERS` | `twilio.smsPhoneNumbers` | Kommaseparerade nummer som varje SMS skickas från. Krävs för `sms-only` |
| `GLOBAL_TWILIO_CALL_VOICE` | `twilio.callVoice` | Valfritt: rösten som samtalen talar med, en av rösterna i [Rösten som samtalen använder](#rösten-som-samtalen-använder). Den läses med eller utan `GLOBAL_TWILIO_ACCOUNT_SID`, och så länge den är angiven visar **Röst för samtal** i Admin Dashboard den skrivskyddat |
| `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` | `twilio.letProjectsChooseCallVoice` | Valfritt: `true` eller `false`, om varje projekt väljer sin egen röst, som i [Projekt som väljer sin egen röst](#projekt-som-väljer-sin-egen-röst). Den läses med eller utan `GLOBAL_TWILIO_ACCOUNT_SID`, och så länge den är angiven visar **Låt projekt välja rösten för sina samtal** i Admin Dashboard den låst |

Med Helm anger du dem under `twilio` i dina values. För att hålla auth-token utanför de values som Helm sparar med varje release lägger du den i en egen Secret och anger den Secret i `twilio.existingSecret.name`:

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

Sätt telefonnummer inom citattecken i en values-fil, och skicka dem med `--set-string` i stället för `--set`: utan citattecken är `+14155550100` ett tal, som charten avvisar. Charten avvisar också andra `twilio`-värden utan `twilio.accountSid` (alla utom `twilio.callVoice` och `twilio.letProjectsChooseCallVoice`, som gäller oavsett vem som anger kontot), ett Account SID utan auth-token, en auth-token som anges både i `twilio.authToken` och i en Secret, en `twilio.callVoice` som inte är en av rösterna, och en `twilio.letProjectsChooseCallVoice` som inte är `true` eller `false`. Med Terraform anger du samma värden på en `helm_release`, med auth-token som ett känsligt värde.

Med Docker Compose anger du `GLOBAL_TWILIO_`-inställningarna i `config.env` och kör sedan `npm run start` för att återskapa containrarna.

OneUptime läser variablerna när den startar. Om någon av dem är fel, till exempel ett telefonnummer som OneUptime inte kan läsa eller en saknad auth-token, skickar kontot inga SMS och ringer inga samtal förrän det är åtgärdat; serverns logg, **Admin Dashboard > Inställningar > Samtal och SMS** och checklistan på `/admin/setup` nämner variabeln. En `GLOBAL_TWILIO_CALL_VOICE` som inte namnger någon röst som OneUptime erbjuder stoppar inga samtal: samtal talar med kontots standardröst tills den är åtgärdad, och samma tre ställen nämner den. En `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` som varken är `true` eller `false` låter inget projekt välja sin röst förrän den är åtgärdad, och samma tre ställen nämner också den. Auth-token visas aldrig. För att ändra kontot ändrar du variablerna och startar om OneUptime: Admin Dashboard ändrar det inte.

### Hantera projektkonfigurationer med Terraform

En projektkonfiguration är också resursen `oneuptime_call_and_sms_config` i [Terraform-providern](/docs/terraform/index), och en datakälla med samma namn läser en. Auth Token är känsligt, så planer, loggar och utdata visar det aldrig. Skicka in det i en känslig variabel:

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

- **Projektstandard.** Terraform gör bara en konfiguration till projektets standard med `is_project_default = true`. Utelämnas det skickar Terraform `false`, så ett projekts första konfiguration blir inte standard som den blir i dashboarden. Sätt det på en konfiguration för varje sorts meddelande: två med samma `used_for` som båda sätter det tar standarden från varandra vid varje apply. OneUptime sätter `is_project_default_for_sms` och `is_project_default_for_calls`, som Terraform bara läser.
- **Telefonnummer.** Skriv varje nummer med `+` och landskoden. Mellanslag, bindestreck, punkter och parenteser mellan siffrorna går bra: OneUptime sparar `+1 415 555 0100` som `+14155550100`, och Terraform läser det som numret du skrev, så en plan visar inga ändringar.
- **API-nyckel.** Nyckeln som Terraform använder måste kunna läsa Auth Token: **Projektägare**, **Projektadministratör** eller **Read Call and SMS** i en anpassad roll, utöver att skapa och redigera konfigurationer. Med en nyckel som inte kan det misslyckas läsningen av konfigurationen, och felet säger vem som får läsa token.
- **Referenser.** `call_sms_config_id` på en statussida och `project_call_sms_config_id` på en inkommande samtalspolicy tar konfigurationens `id`.

### Separata nummer för samtal och SMS

Ett Twilio-nummer kan ringa samtal och skicka SMS, eller bara det ena, och i vissa länder klarar inget nummer båda: nationella nummer kan vara endast för röst, medan SMS behöver ett mobilnummer. En konfiguration, ett projekts eller installationens, kan ange nummer för SMS under **Fler fält**:

| Fält | Vad som skickas därifrån |
| --- | --- |
| **Twilio primärt telefonnummer** | Samtal, och SMS så länge inga SMS-nummer är angivna |
| **Twilio sekundära telefonnummer** | Samtal, och SMS så länge inga SMS-nummer är angivna, till mottagare i varje nummers land |
| **Twilio SMS-telefonnummer** | Varje SMS när de är angivna: från numret i mottagarens land, annars från det första |

Om ditt nummer bara kan ringa samtal behåller du det som **Twilio primärt telefonnummer** och anger ett nummer som kan skicka SMS, till exempel ett mobilnummer, under **Twilio SMS-telefonnummer**. Så snart en konfiguration anger SMS-nummer skickas inga SMS från dess andra nummer, så ange varje nummer som ska skicka SMS.

En konfiguration utan SMS-nummer skickar SMS från samma nummer som samtal, som tidigare. **Skicka test-SMS** och **Skicka testsamtal** går ut från det nummer som ett riktigt SMS eller samtal till samma mottagare skulle gå ut från. Om Twilio avvisar ett SMS med fel 21606 kan numret inte skicka SMS: lägg till ett som kan under **Twilio SMS-telefonnummer**.

> [!NOTE]
> Vilka nummer som kan skicka SMS, och om en avsändare först måste registreras, skiljer sig från land till land: där registrering krävs kan ett SMS från ett oregistrerat nummer blockeras eller flaggas som skräppost. Innan du förlitar dig på ett nummer, kontrollera [Twilios SMS-riktlinjer](https://www.twilio.com/en-us/guidelines/sms) för varje land du skickar till.

### Ett konto endast för SMS, eller endast för samtal

Ett konto som du bara använder för SMS, eller bara för samtal, behöver inget nummer för det andra. Välj det under **Använd det här kontot för**, så frågar formuläret bara efter de nummer som valet behöver:

| Val | Nummer som behövs | Vad det aldrig skickar |
| --- | --- | --- |
| **Samtal och SMS** | **Twilio primärt telefonnummer** | Ingenting |
| **Endast SMS** | **Twilio SMS-telefonnummer** | Samtal |
| **Endast samtal** | **Twilio primärt telefonnummer** | SMS |

Ett projekt har en standard för SMS och en standard för samtal, och en konfiguration är standard för det den skickar. I en konfigurations radmeny gör **Ange som projektstandard för SMS** eller **Ange som projektstandard för samtal** den till standard för det den skickar och låter den andra standarden vara som den är, så en konfiguration inställd på **Endast SMS** och en inställd på **Endast samtal** kan båda vara standard. En konfiguration inställd på **Samtal och SMS** tar båda. Kolumnen **Projektstandard** visar vad varje konfiguration är standard för, och **Sluta använda som projektstandard** i radmenyn avslutar det.

Det som ingen standard skickar går ut som det skulle ha gjort utan en konfiguration: så länge den enda standarden är inställd på **Endast SMS** går samtal till projektets medlemmar via konfigurationen för hela installationen. Om ingen konfiguration kan skicka ett meddelande står det i meddelandets logg att projektets konfiguration inte används för det, och vem som kan ändra det.

Statussidor erbjuder bara de konfigurationer som skickar SMS, och **Skicka test-SMS** och **Skicka testsamtal** visas bara för det som en konfiguration skickar. Alla befintliga konfigurationer är som tidigare inställda på **Samtal och SMS**. Via API:et och Terraform är valet fältet `usedFor`, och en konfiguration utan de nummer som valet behöver avvisas.

### Rösten som samtalen använder

Samtal talar med den röst som ditt Twilio-konto använder som standard: Twilios kostnadsfria Basic-röst, om du inte har valt en annan i Twilio Console. Enligt Twilio är Basic-rösterna inte avsedda för produktion, så varje konto kan i stället tala med en av de här neurala rösterna. Välj rösten för kontot för hela installationen i kortet **Röst för samtal** på **Admin Dashboard > Inställningar > Samtal och SMS**, och för en projektkonfiguration i **Röst för samtal** under **Fler fält**. För att ange rösten för kontot för hela installationen från kod använder du `GLOBAL_TWILIO_CALL_VOICE` (`twilio.callVoice` med Helm): se [Ange kontot för hela installationen med miljövariabler](#ange-kontot-för-hela-installationen-med-miljövariabler).

| Röst | Skapad av | Hur den låter |
| --- | --- | --- |
| `Polly.Joanna-Neural` | Amazon Polly | Amerikansk engelska, kvinnlig röst |
| `Polly.Matthew-Neural` | Amazon Polly | Amerikansk engelska, manlig röst |
| `Polly.Amy-Neural` | Amazon Polly | Brittisk engelska, kvinnlig röst |
| `Polly.Brian-Neural` | Amazon Polly | Brittisk engelska, manlig röst |
| `Google.en-US-Neural2-F` | Google | Amerikansk engelska, kvinnlig röst |
| `Google.en-US-Neural2-J` | Google | Amerikansk engelska, manlig röst |

Alla samtal via kontot talar med den rösten: jourlarm och svaret på knappen du trycker på, meddelandet som lämnas i röstbrevlådan, verifieringskoder, **Skicka testsamtal** och hälsningarna i en policy för inkommande samtal. Med de här rösterna stavas ett nummer som `INC-42` med SSML, vilket låter mer naturligt än de åtskilda bokstäver som andra röster får. Twilio tar betalt för de här rösterna på kontot som ringer samtalet: $0.0032 per 100 tecken i november 2026, under 3 amerikanska cent per larmsamtal på alla språk. Se [Twilios röstpriser](https://www.twilio.com/en-us/voice/pricing/us). Lämna fältet **Röst för samtal** tomt för att behålla kontots standardröst. Via API:et och Terraform är rösten fältet `twilioCallVoice`, och en röst som inte finns i tabellen avvisas.

#### Samtal på andra språk

Ett larmsamtal till någon som använder OneUptime på ett annat språk är på det språket när kontot talar med en av rösterna ovan: orden är skrivna på språket, och en röst på språket säger dem, en kvinnoröst om kontot talar med en kvinnoröst och en mansröst om det talar med en mansröst. Uppmaningen att trycka, detaljerna som upprepas när ingen knapp trycks, svaret på fel knapp och svaren på knapparna är alla på språket, och knapparna förblir 1 och 2. Det här är rösterna, från Twilios lista över neurala röster, kontrollerade den 27 november 2026; de kostar lika mycket som rösterna ovan:

| Språk | Kvinnoröst | Mansröst |
| --- | --- | --- |
| Tyska | `Polly.Vicki-Neural` | `Polly.Daniel-Neural` |
| Franska | `Polly.Lea-Neural` | `Polly.Remi-Neural` |
| Spanska | `Polly.Lucia-Neural` | `Polly.Sergio-Neural` |
| Italienska | `Polly.Bianca-Neural` | `Polly.Adriano-Neural` |
| Portugisiska | `Polly.Camila-Neural` | `Polly.Thiago-Neural` |
| Nederländska | `Polly.Laura-Neural` | `Google.nl-NL-Wavenet-G` |
| Danska | `Polly.Sofie-Neural` | `Google.da-DK-Wavenet-G` |
| Norska | `Polly.Ida-Neural` | `Google.nb-NO-Wavenet-G` |
| Svenska | `Polly.Elin-Neural` | `Google.sv-SE-Wavenet-G` |
| Ryska | `Google.ru-RU-Wavenet-A` | `Google.ru-RU-Wavenet-B` |
| Japanska | `Polly.Kazuha-Neural` | `Polly.Takumi-Neural` |
| Koreanska | `Polly.Seoyeon-Neural` | `Google.ko-KR-Neural2-C` |
| Förenklad kinesiska | `Polly.Zhiyu-Neural` | `Google.cmn-CN-Wavenet-B` |
| Traditionell kinesiska | `Google.cmn-TW-Wavenet-A` | `Google.cmn-TW-Wavenet-B` |
| Hindi | `Polly.Kajal-Neural` | `Google.hi-IN-Neural2-B` |
| Arabiska | `Google.ar-XA-Wavenet-A` | `Google.ar-XA-Wavenet-B` |
| Persiska | Ingen: samtal är på engelska | Ingen: samtal är på engelska |

Varken Amazon Polly eller Google har en persisk röst, så ett samtal till någon som använder OneUptime på persiska är på engelska, liksom alla samtal via ett konto som behåller sin standardröst, som bara talar engelska. Ett samtals logg sparar det samtalet sa, på det språk det sa det på. Samtalet som verifierar ett telefonnummer är också på språket hos den person som numret tillhör: det säger sin kod en siffra i taget, med en paus mellan siffrorna, tre gånger. Detsamma gäller **Skicka testsamtal** och testsamtalet på **Admin Dashboard > Inställningar > Samtal och SMS**, på språket hos den person som skickar dem. Hälsningarna i en policy för inkommande samtal sägs på det språk som dess team anger att de är skrivna på, av språkets röst av samma slag som kontots: se [Meddelanden på ditt språk](/docs/on-call/incoming-call-policy#meddelanden-på-ditt-språk). Via din egen [SMS- och samtalsgateway](/docs/self-hosted/sms-and-call-gateway) får ett samtal sina ord på engelska och på personens språk, persiska inräknat, och din gateway väljer rösten.

#### Projekt som väljer sin egen röst

På en självhostad installation kan en huvudadministratör låta varje projekt välja rösten för sina samtal via kontot för hela installationen: slå på **Låt projekt välja rösten för sina samtal** i kortet **Projektens röster** på **Admin Dashboard > Inställningar > Samtal och SMS**. En **Projektägare** eller **Projektadministratör** väljer den sedan i kortet **Röst för samtal** under **Fler inställningar** på **Projektinställningar > Aviseringar > Aviseringskanaler**, och ett projekt som inte väljer någon talar med installationens röst. Twilio tar betalt för varje projekts röst på kontot för hela installationen, så reglaget är avstängt från början, och stänger du av det talar alla projekt med installationens röst igen. OneUptime Cloud erbjuder inte det här: välj en röst med en egen projektkonfiguration. Via API:et är rösten projektets fält `callVoice`, som avvisas så länge reglaget är avstängt. För att ange reglaget från kod sätter du `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` (`twilio.letProjectsChooseCallVoice` med Helm) till `true` eller `false`: så länge den är angiven visas reglaget låst, med variabelns namn, och kan bara ändras där.

### Röstbrevlåda vid joursamtal

För Twilio är ett samtal som röstbrevlådan svarar på besvarat, precis som ett samtal som en person svarar på. Därför frågar varje joursamtal Twilio i bakgrunden om en person eller röstbrevlådan svarade, med [telefonsvarardetektering](https://www.twilio.com/docs/voice/answering-machine-detection): den som svarar hör larmet direkt. Ett samtal som röstbrevlådan svarar på räknas som obesvarat, precis som ett samtal som ringer ut, och larmet fortsätter som för ett missat samtal. Så snart hälsningen är slut lämnar OneUptime ett kort meddelande med det samtalet sa. Samtalets logg säger om ett meddelande lämnades, och det gör även incidentens feed: "Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3. It went to voicemail, and a message was left."

Twilio tar betalt för telefonsvarardetektering för varje besvarat samtal som kontrolleras, på kontot som ringer samtalet: hela installationens konto eller projektets egen konfiguration. Den är påslagen för alla projekt. Stäng av **Röstbrevlåda vid joursamtal** under **Fler inställningar** på **Projektinställningar > Aviseringar > Aviseringskanaler** för att stänga av den: ett samtal som röstbrevlådan svarar på räknas då som besvarat, som tidigare. **Skicka testsamtal** och inkommande samtal kontrolleras aldrig. Precis som samtalsresultat behöver den att Twilio kan nå din server: se nästa avsnitt.

## 3. Konfigurera nätverksåtkomst

Att skicka fungerar med enbart utgående åtkomst. Leveransuppdateringar, samtalsresultat, kvittering med knappsatsen och inkommande samtal kräver att Twilio når din server.

```mermaid title="Utgående sändningar, inkommande återanrop"
sequenceDiagram
    participant O as OneUptime
    participant T as Twilio
    participant P as Jourhavandes telefon
    O->>T: Skickar ett SMS eller<br/>startar ett samtal
    T->>P: SMS eller röstsamtal
    T-->>O: Återanrop med<br/>SMS-leveransstatus
    P->>T: Trycker 1 för att kvittera
    T-->>O: Återanrop med<br/>knappsatsinmatning
```

En privat installation behöver DNS-uppslag och utgående HTTPS över TCP 443 till Twilio för att skicka SMS och samtal. Twilio rekommenderar att tillåta utgående HTTPS till `*.twilio.com` eftersom API-adresserna är dynamiska; se [Twilios IP-adresser](https://help.twilio.com/articles/115015934048-All-About-Twilio-IP-Addresses). Tillämpa det på utgående trafik från OneUptime-applikationens arbetslast, inklusive Kubernetes NetworkPolicies och externa brandväggar.

Inkommande åtkomst beror på funktionen:

| Funktion | Måste Twilio nå OneUptime? |
| --- | --- |
| Skicka SMS | Nej. Uppdateringar av leveransstatus behöver dock ett återanrop. |
| Ett enkelt testsamtal med röst | Nej. OneUptime skickar de talade instruktionerna med den utgående API-begäran. |
| Veta om ett joursamtal besvarades | Ja. Twilio meddelar hur varje samtal slutade, och om en person eller röstbrevlådan svarade, så att incidentens feed kan säga när någon inte svarade. Samtal går ut även utan det. |
| Trycka 1 för att kvittera ett jourlarm | Ja. Twilio skickar knappsatsinmatningen till OneUptime. |
| Policyer för inkommande samtal | Ja. Twilio hämtar samtalsinstruktioner och rapporterar resultatet av uppringningen. |

Det här är de externa sökvägarna via OneUptimes Nginx-gateway. Platshållarna skiljer sig för varje avisering:

| Metod | Sökväg | Syfte |
| --- | --- | --- |
| POST | `/notification/sms/status-callback/:smsLogId/:token` | SMS-leveransstatus |
| POST | `/notification/call/status-callback/:callLogId/:token` | Samtalsresultat |
| POST | `/notification/call/amd-callback/:callLogId/:token` | Om en person eller röstbrevlådan svarade på ett joursamtal |
| POST | `/api/user-notification-log-timeline/call/gather-input/:itemId?token=...` | Kvittering med knappsatsen |
| POST | `/notification/incoming-call/voice` | Valfria instruktioner för inkommande samtal |
| POST | `/notification/incoming-call/dial-status/:callLogId/:callLogItemId` | Valfria resultat av routning av inkommande samtal |
| POST | `/notification/incoming-call/ended` | Valfritt slut på ett inkommande samtal |

OneUptime skapar URL:erna för SMS, samtalsresultat och kvittering automatiskt. Ersätt inte deras token med en fast webhook-URL. För inkommande samtal följer du [policyer för inkommande samtal](/docs/on-call/incoming-call-policy), som konfigurerar numrets webhook när du kopplar ett nummer.

Twilio kräver [offentligt nåbara webhook-URL:er](https://www.twilio.com/docs/usage/webhooks/webhooks-overview). Använd ett offentligt betrott TLS-certifikat och bevara den ursprungliga värden, protokollet, sökvägen, frågeparametrarna, kroppen och headern `X-Twilio-Signature` genom proxyer. Varje återanrop i tabellen kontrollerar Twilios signatur, som görs med Auth Token för det Twilio-konto som skickade SMS:et eller ringde samtalet: projektets Twilio-konfiguration eller kontot för hela installationen. Återanropen för SMS-leverans, samtalsresultat och röstbrevlåda kontrollerar också token i sin URL, och kvittering med knappsatsen den signerade token i sin fråga: signaturen visar att en begäran kommer från Twilio, och token vilket SMS eller samtal den gäller. Ett återanrop vars signatur inte stämmer avvisas med 403 och ändrar ingenting. Visa inte token i delade loggar eller skärmbilder. Se [Twilios webhook-säkerhet](https://www.twilio.com/docs/usage/webhooks/webhooks-security).

> [!IMPORTANT]
> Twilio signerar exakt den URL som anropas och varje parameter som skickas, så OneUptime avvisar ett återanrop som en proxy har ändrat på vägen, och då slutar SMS-leveransstatus, samtalsresultat och kvittering med knappsatsen att uppdateras. Kontrollera att varje proxy mellan Twilio och OneUptime skickar vidare sökvägen, frågesträngen, kroppen och headern `X-Twilio-Signature` oförändrade, utan omdirigering. OneUptime kontrollerar signaturen mot den URL som `HOST` och `HTTP_PROTOCOL` ger, och mot den som begärans headrar `Host`, `X-Forwarded-Host` och `X-Forwarded-Proto` anger, så det räcker att en av dem är den offentliga URL som Twilio anropade. När ett återanrop avvisas har serverns logg en rad vars meddelande börjar med `Twilio callback refused` och säger varför, utan token eller Auth Token, på varje loggnivå om inte loggningen är avstängd. Varje typ av återanrop får högst en sådan rad i minuten, med hur många av den typen som avvisades, så att en proxy som förstör varje återanrop inte översvämmar loggen.

OneUptime-hälsa i administratörspanelen säger när Twilios återanrop avvisas eller inte kommer fram, och det gör även doctor. ”Återanrop från Twilio avvisade” är ett fynd för varje typ av återanrop som OneUptime avvisade det senaste dygnet: knapptryckningar, samtalsstatusar, rapporter från telefonsvarare eller SMS-leveransstatusar. Det säger hur många som avvisades, när det senaste var och varför, utan token eller Auth Token, och det försvinner ett dygn efter den senaste avvisningen: ett återanrop av den typen som har godtagits sedan dess tar inte bort det, eftersom ett projekts återanrop fortfarande kan avvisas medan andras går igenom. ”Återanrop från Twilio når inte den här servern” säger att 10 eller fler SMS och samtal som skickats via Twilio det senaste dygnet har väntat mer än 30 minuter på sin status, och att inget återanrop kom efter att det senaste av dem skickades: SMS:en står kvar på Skickar och samtalen på Ringer. Det försvinner när återanrop kommer fram igen. Var och en är en varning, och något att åtgärda medan jourlarm via samtal går ut via Twilio, eftersom det då inte fungerar att trycka 1 för att bekräfta. En avvisad knapptryckning är alltid något att åtgärda: det var en jourhavande som bekräftade. Avvisade återanrop pekar på en proxy som ändrar dem, eller på att värden, protokollet eller Auth Token ändrades mellan ett utskick och dess återanrop, som anteckningen ovan säger. Återanrop som aldrig kommer fram pekar på en server som Twilio inte kan nå: publicera den som nästa avsnitt visar. Supportpaketet innehåller antalen, för varje typ av återanrop, och hur många SMS och samtal som fortfarande väntar.

### Publicera återanrop från en privat installation

:::steps
1. Publicera DNS för ditt OneUptime-värdnamn, till exempel `oneuptime.example.com`, så att det pekar på en omvänd proxy eller lastbalanserare som nås från internet. Tillåt inkommande TCP 443 och konfigurera ett offentligt betrott certifikat med fullständig kedja. En privat IP, DNS som bara fungerar internt eller en administratörs VPN-anslutning ger inte Twilio någon anslutning.
2. Ge gatewayen en nätverksväg till OneUptimes privata ingress, direkt eller via ditt eget site-to-site-VPN eller private link. Tillåt tjänstens uppströmsport. En Kubernetes-tjänst av typen `ClusterIP` behöver en nåbar ingress eller en annan väg från gatewayen. Håll databaser och andra interna tjänster privata.
3. Publicera bara de återanropssökvägar från tabellen ovan som du använder. Vidarebefordra dem via OneUptimes Nginx-gateway, som mappar det externa prefixet `/notification` till applikationen. Behåll `/api` på vägen för kvittering med knappsatsen. Bevara HTTP-metoden och begärans data; omdirigera inte till en annan URL. Bevara den offentliga `Host` och sätt betrodda vidarebefordringsheaders för den offentliga värden och HTTPS-schemat i din proxy.
4. Undanta de här vägarna från webbläsar-SSO, CAPTCHA och proxyns inloggningssidor. Låt OneUptimes autentisering av återanrop vara påslagen. Begränsa åtkomsten till det privata ursprunget till gatewayen och behöriga interna klienter.
5. Sätt `HOST=oneuptime.example.com` och `HTTP_PROTOCOL=https` i Docker Composes `config.env`, eller `host: oneuptime.example.com` och `httpProtocol: https` i Helm-values. Tillämpa ändringen i installationen och vänta tills applikationen har startat om. De här inställningarna skapar URL:er; de skapar inte DNS, certifikat eller brandväggsregler. OneUptime har ingen separat inställning för ett värdnamn för Twilio-återanrop. Om värdnamnet ändras uppdaterar du även webhooken för befintliga Twilio-telefonnummer.
:::

Dashboarden kan ligga kvar på en privat ingress: med delad DNS slår anställda upp samma värdnamn till den ingressen via företagsnätet eller VPN, medan Twilio slår upp det till gatewayen. Leverera ett certifikat som är giltigt för värdnamnet åt båda hållen. OneUptimes [inställningar för åtkomst till privata nätverk](/docs/self-hosted/private-network-access) styr utgående begäranden till interna tjänster; `ALLOW_PRIVATE_NETWORK_WEBHOOKS` publicerar ingen inkommande endpoint.

### IP-begränsningar och installationer utan inkommande åtkomst

Twilios vanliga källadresser för webhooks ändras, så använd inte SIP- eller medie-IP-intervall som tillåtelselista för återanrop. Kvalificerade Twilio-utgåvor erbjuder [Static Proxy for Webhooks](https://www.twilio.com/docs/iam/twilio-editions/twilio-static-proxy). Kontrollera att din utgåva är kvalificerad och vilka produkter som stöds, och konfigurera din brandvägg med de intervall som Twilio publicerar nu; fortsätt att validera återanrop även när du använder det.

> [!WARNING]
> Om en policy förbjuder inkommande anslutningar kan sändning av SMS och enkel inbyggd röstuppspelning fungera med utgående HTTPS. Uppdateringar av SMS-leverans, samtalsresultat, kvittering med knappsatsen och routning av inkommande samtal fungerar inte utan nåbara återanrop. En helt frånkopplad installation kan inte använda Twilio.

För utveckling beskriver Twilios [guide för att testa webhooks](https://www.twilio.com/docs/usage/webhooks/webhook-testing) hur man använder en offentlig tunnel: vidarebefordra den till en proxy som bara tillåter de nödvändiga vägarna, konfigurera värdnamnet du får som ovan och stoppa tunneln efter testet. En tunnel öppnar ändå för inkommande åtkomst.

## 4. Testa leverans och återanrop separat

:::steps
1. Kontrollera utanför företagsnätet och VPN att värdnamnet för återanrop slås upp till den offentliga gatewayen och levererar ett giltigt TLS-certifikat. En GET från webbläsaren testar inte de här POST-återanropen.
2. Använd **Skicka test-SMS** och **Skicka testsamtal** på projektets Twilio-konfiguration. Bekräfta att det kommer fram till mottagartelefonen. Båda kräver behörighet att lägga till Twilio-konfigurationer: **Projektägare**, **Projektadministratör** eller **Create Call and SMS** och **Read Call and SMS** i en anpassad roll. En person kan skicka 20 test i timmen, testlarm inräknade.
3. Ställ in användarens verifierade SMS- eller samtalskontakt och aviseringsregler, och utlös sedan ett kontrollerat jourlarm. Tryck 1 och bekräfta kvitteringen i OneUptime. Om du använder policyer för inkommande samtal ringer du det konfigurerade numret och kontrollerar routningen och samtalsloggen.
4. Bekräfta SMS-leveransstatusen i OneUptime, under [Aviseringsloggar](/docs/notifications/notification-logs), och i Twilios meddelandeloggar. En godkänd sändning bevisar inte leverans; [Twilio rapporterar senare statusändringar via återanrop](https://www.twilio.com/docs/messaging/guides/track-outbound-message-status).
:::

För det installationsomfattande kontot väntar test-SMS:et på sidan Serverkonfiguration i administratörspanelen i upp till 20 sekunder på att Twilio ska säga hur SMS:et slutade. Det säger att SMS:et levererades, eller att det inte gjorde det och varför: till exempel Twilio-fel 30034 när det avsändande numret inte är registrerat för A2P 10DLC, vilket amerikanska operatörer kräver. När Twilio inte säger något under den tiden säger det att Twilio tog emot SMS:et, som tidigare.

Administratörspanelen följer också vad Twilios återanrop säger om det installationsomfattande kontots SMS och samtal efter att Twilio tog emot dem. Den säger att SMS misslyckas när fem av dem slutar olevererade inom en timme av en orsak som gäller det avsändande numret eller kontot, till exempel 30034, eller när de slutar olevererade utan tydlig orsak till tre eller fler nummer. Orsaken anger Twilios felkod och vad den betyder: för 30034, registrera det avsändande numret för A2P 10DLC i Twilio Console. En telefon som är avstängd eller inte kan ta emot SMS räknas inte. SMS visas som fungerande igen när ett SMS från det numret levereras: SMS som Twilio fortsätter att ta emot avslutar det inte. När operatörerna där SMS:en skulle fram avvisade dem, som vid 30034, måste det levererade SMS:et gå till ett nummer med samma landsnummer, till exempel +1 för USA och Kanada: ett SMS som levereras till ett annat land avslutar det inte. SMS och samtal via ett projekts egen Twilio-konfiguration ändrar aldrig vad administratörspanelen säger. En gång om dagen, och inom fem minuter efter att inställningarna har sparats, läser OneUptime också det installationsomfattande kontot från Twilio, utan att skicka något. När Twilio avvisar dess Account SID och Auth Token (Twilio-fel 20003), eller säger att kontot är avstängt eller stängt, visas SMS och samtal som misslyckade med Twilios ord tills en senare kontroll eller ett SMS går igenom, och sidan Serverkonfiguration säger när inloggningsuppgifterna senast kontrollerades.

| Symtom | Var du ska titta |
| --- | --- |
| Inget skickas | Autentiseringsuppgifter, numrets funktioner, kontots begränsningar och den utgående anslutningen. |
| Twilio avvisar SMS med fel 21606 | Numret kan inte skicka SMS. Lägg till ett som kan under **Twilio SMS-telefonnummer**: se [Separata nummer för samtal och SMS](#separata-nummer-för-samtal-och-sms). |
| Samtal eller SMS går via ett annat konto än projektets | Ingen konfiguration är projektets standard för dem: kolumnen **Projektstandard** visar vad varje konfiguration är standard för. Se [Ett konto endast för SMS, eller endast för samtal](#ett-konto-endast-för-sms-eller-endast-för-samtal). |
| SMS:et eller samtalet kommer fram, men status eller kvittering uppdateras inte | Återanrops-URL:en och loggarna från den offentliga ingressen. Twilios [vägledning om fel vid HTTP-hämtning](https://www.twilio.com/docs/api/errors/11200) hjälper till med återanrop som inte nås, TLS-problem och HTTP-fel. En 403 betyder att OneUptime avvisade återanropet: serverns logg säger varför, på en rad vars meddelande börjar med `Twilio callback refused`, högst en gång i minuten för varje typ av återanrop. OneUptime-hälsa i administratörspanelen säger när återanrop avvisas eller inte kommer fram. |

Ett lyckat testsamtal bevisar inte ensamt att återanrop kan nås.

### När ett projekts konfiguration slutar skicka

SMS och samtal till ett projekts medlemmar går via dess standardkonfiguration och faller aldrig tillbaka på det installationsomfattande kontot, så en konfiguration vars Twilio-konto avvisar dem, till exempel efter att dess **Auth Token** har bytts eller kontot har stängts av, stoppar dem. OneUptime håller reda på hur det gick för meddelandena som skickades via varje projektkonfiguration, och säger när den slutar fungera:

- Kolumnen **Status** i tabellen **Twilio-konfiguration** visar **Misslyckas**, sedan när, och vad som slutade fungera: SMS, samtal eller båda. För ett Twilio-fel som OneUptime känner till säger den vad felet betyder och vad du ska göra, och Twilios egna ord och felkod finns under **Detaljer**. Bara en **Projektägare**, en **Projektadministratör** eller någon med **Read Call and SMS** i en anpassad roll ser kolumnen.
- **Inställningarnas hälsa** listar konfigurationen under **Larm kommer inte fram**, och **Öppna Twilio-konfiguration** öppnar dess tabell.
- Projektägarna får ett e-postmeddelande varje gång den börjar misslyckas.
- Panelerna som säger om larm kan nå projektets medlemmar via SMS eller samtal, till exempel den guidade jourkonfigurationen, säger att de inte kan det, även på OneUptime Cloud.

Att en enskild mottagare avvisas, till exempel ett nummer som inte finns (Twilio-fel 21211), säger ingenting om konfigurationen och lämnar den som den är. Att Twilio ber om att sakta ner, ett fel hos Twilio eller inget svar alls från Twilio markerar den som misslyckad först när det har pågått i 15 minuter. Nästa SMS eller samtal som går ut via den, ett test inräknat, rensar allt detta, och det gör även att du sparar dess konto, Auth Token, nummer eller vad den används till.

## 5. Verifiera teammedlemmarnas telefonnummer

När du lägger till ett telefonnummer för SMS eller samtal skickas dess verifieringskod direkt, och verifieringsdialogen öppnas. Den visar när koden skickades och hur länge den gäller, och skickar en ny kod på begäran, högst en gång per minut. Inget behöver skickas igen innan du verifierar.

När ingen kod kan skickas säger dialogen varför i stället för att påstå att en kod har skickats: till exempel att inget Twilio-konto är konfigurerat, så länge det varken finns en standardkonfiguration för projektet eller konfigurationen för hela installationen ovan. Ett nummer vars första kod inte kan skickas läggs inte till, och formuläret visar orsaken, till exempel att Twilio nekar ett mottagarland.

Ett nummer som är verifierat för SMS är också verifierat för samtal, utan en andra kod. Verifiering via samtal verifierar inte SMS, eftersom ett nummer som tar emot samtal, som en fast telefon, inte alltid kan ta emot textmeddelanden. Om Twilio accepterar en kod som aldrig kommer fram visar projektets SMS-logg dess leveransstatus.

SMS:et med koden är på det språk som personen använder OneUptime på, liksom samtalet, med koden i slutet som vanliga siffror. Det ryms i ett enda SMS på alla språk: ett som är skrivet med latinska bokstäver skickas i GSM-7-alfabetet, så några få accenter, som spanskans ó, utelämnas, och ett på en annan skrift, som ryska eller japanska, i Unicode.

En huvudadministratör kan låta ett larm nå ett nummer för SMS eller samtal som en **Projektägare** eller **Projektadministratör** har lagt till åt en kollega, innan ägaren verifierar det: slå på **Tillåt sökning på administratörstillagda telefonnummer före verifiering** i kortet **Verifiering av administratörstillagda telefonnummer** under **Fler inställningar** på **Admin Dashboard > Inställningar > Samtal och SMS**. Ingen kod skickas då när ett sådant nummer läggs till, och det kan utan att vänta hamna i ett steg i personens Så når man mig, markerat som ej verifierat tills personen verifierar det: se [En kollegas regler](/docs/notifications/on-call-rules#en-kollegas-regler). Reglaget är avstängt från början, och så länge det är avstängt når ett larm ett nummer först när ägaren har verifierat det. OneUptime Cloud erbjuder inte det här.

## Nästa steg

:::cards
- [Policy för inkommande samtal](/docs/on-call/incoming-call-policy): Låt den som ringer nå dina jourhavande ingenjörer via ett Twilio-nummer.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Bestäm vem som larmas på varje nivå, via SMS, samtal eller någon annan metod.
- [SMS- och samtalsgateway](/docs/self-hosted/sms-and-call-gateway): Skicka SMS och samtal via din egen leverantör i stället för Twilio.
- [SMTP](/docs/emails/smtp): Skicka även e-post via din egen e-postserver.
- [Åtkomst till privata nätverk](/docs/self-hosted/private-network-access): Låt arbetsflöden och webhooks nå interna verktyg.
- [Mätvärden för aviseringsleverans](/docs/self-hosted/notification-delivery-metrics): Mät hur många SMS och samtal som når Twilio och telefonen.
:::
