# Twilio-integration

En selvhostet OneUptime sender SMS- og stemmealarmer gennem din egen Twilio-konto, og du betaler Twilio direkte. Twilio-legitimationsoplysningerne gemmer du i OneUptimes dashboard, for ét projekt eller for hele installationen. En installation, der udrulles fra kode, kan i stedet angive kontoen for hele installationen med miljøvariabler, som Helm-chartet og Docker Compose giver videre: se [Angiv kontoen for hele installationen med miljøvariabler](#angiv-kontoen-for-hele-installationen-med-miljøvariabler).

> [!NOTE]
> En gammel migrering importerede `TWILIO_ACCOUNT_SID`, `TWILIO_AUTH_TOKEN` og `TWILIO_PHONE_NUMBER` én gang; at ændre de variabler opdaterer ikke legitimationsoplysningerne i en eksisterende installation. Det gør `GLOBAL_TWILIO_`-variablerne nedenfor.

:::cards
- [Forbered din Twilio-konto](#1-forbered-din-twilio-konto): Legitimationsoplysninger, et telefonnummer og kontoens grænser.
- [Gem legitimationsoplysningerne](#2-gem-legitimationsoplysningerne-i-oneuptime): For ét projekt eller for hele installationen.
- [Konfigurer netværksadgang](#3-konfigurer-netværksadgang): Hvad Twilio skal kunne nå på din server, og hvornår.
- [Bekræft telefonnumre](#5-bekræft-teammedlemmers-telefonnumre): Hvordan teammedlemmernes numre bekræftes.
:::

## 1. Forbered din Twilio-konto

:::steps
### Kopiér dine legitimationsoplysninger

Åbn [Twilio Console](https://console.twilio.com/), og kopiér dit **Account SID** og dit **Auth Token**.

### Skaf et telefonnummer

Skaf et Twilio-telefonnummer med de SMS- og/eller stemmefunktioner, du har brug for; Twilio Console viser, hvad hvert nummer kan. Brug formatet E.164 med landekode til afsender- og modtagernumre. Hvor intet nummer kan begge dele, skaffer du et til opkald og et til SMS: se [Separate numre til opkald og SMS](#separate-numre-til-opkald-og-sms).

### Tjek kontoens grænser

Tjek kontoens saldo, tilladelserne for destinationslande og de gældende krav til registrering af afsendere. Prøvekonti har begrænsninger på modtagere, geografi og andet, som kan forhindre rigtige advarsler fra OneUptime i at virke; læs [Twilios dokumentation om konti og prøveperioden](https://www.twilio.com/docs/usage/tutorials/how-to-use-your-free-trial-account), før du tester. Brug en opgraderet konto i produktion.
:::

## 2. Gem legitimationsoplysningerne i OneUptime

Gem legitimationsoplysningerne for ét projekt eller én gang for hele installationen:

| | Projektkonfiguration | Konfiguration for hele installationen |
| --- | --- | --- |
| Hvor | Kortet **Twilio-konfiguration** under **Yderligere indstillinger** på **Projektindstillinger > Notifikationer > Notifikationskanaler** | **Admin Dashboard > Indstillinger > Opkald og SMS** |
| Hvem kan sætte den | **Projektejer**, **Projektadministrator** eller **Create Call and SMS** i en brugerdefineret rolle | En master-admin |
| Hvem kan læse dens Auth Token | **Projektejer**, **Projektadministrator** eller **Read Call and SMS** i en brugerdefineret rolle. Andre, der kan se konfigurationen, ser resten af den; tokenet gemmes krypteret | En master-admin |
| Bruges til | SMS til projektets medlemmer, så længe den er projektstandarden for SMS, opkald til dem, så længe den er projektstandarden for opkald, de statussider, den er tildelt, og de politikker for indgående opkald, der bruger den | SMS og opkald til medlemmerne af ethvert projekt, der ikke har en standardkonfiguration til dem |

Sådan tilføjer du en projektkonfiguration:

:::steps
1. Gå til **Projektindstillinger > Notifikationer > Notifikationskanaler**, og åbn **Yderligere indstillinger**.
2. Vælg **Opret Twilio-konfiguration** i **Twilio-konfiguration**.
3. Angiv et navn, og vælg under **Brug denne konto til**, hvad kontoen sender: **Opkald og SMS**, **Kun SMS** eller **Kun opkald**. Angiv derefter **Twilio-konto-SID**, **Twilio-godkendelsestoken** og det nummer, valget beder om: **Twilio primært telefonnummer** til opkald eller **Twilio SMS-telefonnumre** til **Kun SMS**. Under **Flere felter** kan du også angive kommaseparerede **Twilio sekundære telefonnumre** til andre lande og **Twilio SMS-telefonnumre**, hvis dine numre ikke kan sende SMS.
4. **Indstil som projektstandard** er slået til for projektets første konfiguration, så SMS og opkald til projektets medlemmer, herunder vagtnotifikationer, går gennem den, så snart du gemmer. Slå den fra, hvis kontoen kun er til statussider eller indgående opkald. En senere konfiguration starter med kontakten slået fra: Slå den til, eller vælg **Indstil som projektstandard** i konfigurationens rækkemenu for at flytte de beskeder til den. En API-anmodning, der udelader `isProjectDefault`, behandles på samme måde. For en konfiguration, der kun ville tage SMS'erne eller kun opkaldene, siger menuen hvilke: **Indstil som projektstandard for SMS** eller **Indstil som projektstandard for opkald**.
5. Gem. Et projekt har én standard for SMS og én for opkald, så en konfiguration sat til **Kun SMS** og en sat til **Kun opkald** kan begge være standard: se [En konto kun til SMS eller kun til opkald](#en-konto-kun-til-sms-eller-kun-til-opkald). Statussider bruger den konfiguration, der udtrykkeligt er tildelt hver statusside.

> [!IMPORTANT]
> **SMS** og **Telefonopkald** er slået fra fra start i hvert projekt, og indtil de er slået til, kan ingen i projektet tilføje et telefonnummer til dem. En Projektejer, en **Faktureringsadministrator** eller en person med **Manage Billing** slår dem til i kortet **Notifikationskanaler** på samme side.
:::

For en standard for hele installationen kan en administrator i stedet åbne **Admin Dashboard > Indstillinger > Opkald og SMS**, vælge, hvad kontoen sender, redigere Twilio-legitimationsoplysningerne og telefonnumrene og gemme. Medlemmernes notifikationer bruger denne globale konfiguration, når deres projekt ikke har en standard. Hold Auth Token fortroligt.

### Angiv kontoen for hele installationen med miljøvariabler

En ny installation kan starte med SMS og opkald, der virker, uden noget at sætte op i hånden: angiv kontoen for hele installationen med miljøvariabler, fra Terraform eller det, der ellers udruller OneUptime. Når `GLOBAL_TWILIO_ACCOUNT_SID` er angivet, er kontoen den, variablerne beskriver. Kontoen, der er gemt i **Admin Dashboard > Indstillinger > Opkald og SMS**, bruges ikke, og den side viser denne konto skrivebeskyttet, hvert felt med den variabel, der angiver det. Lad `GLOBAL_TWILIO_ACCOUNT_SID` være tom for i stedet at sætte kontoen op i Admin Dashboard. Projektkonfigurationer berøres ikke.

| Variabel | Helm-værdi | Hvad den indeholder |
| --- | --- | --- |
| `GLOBAL_TWILIO_ACCOUNT_SID` | `twilio.accountSid` | Account SID. Først når den er angivet, læser OneUptime de andre variabler |
| `GLOBAL_TWILIO_AUTH_TOKEN` | `twilio.authToken` eller en Secret, der er navngivet i `twilio.existingSecret.name` | Auth Token |
| `GLOBAL_TWILIO_USED_FOR` | `twilio.usedFor` | `calls-and-sms` (også når den er tom), `sms-only` eller `calls-only` |
| `GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER` | `twilio.primaryPhoneNumber` | Nummeret, opkald går ud fra, med landekode. Ikke nødvendigt for `sms-only` |
| `GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS` | `twilio.secondaryPhoneNumbers` | Valgfrit, kommasepareret: numre, der bruges i stedet for det primære nummer til modtagere i deres land |
| `GLOBAL_TWILIO_SMS_PHONE_NUMBERS` | `twilio.smsPhoneNumbers` | Kommaseparerede numre, som alle SMS'er sendes fra. Påkrævet for `sms-only` |
| `GLOBAL_TWILIO_CALL_VOICE` | `twilio.callVoice` | Valgfrit: den stemme, opkald taler med, en af stemmerne i [Den stemme, opkaldene taler med](#den-stemme-opkaldene-taler-med). Den læses med eller uden `GLOBAL_TWILIO_ACCOUNT_SID`, og så længe den er angivet, viser **Stemme til opkald** i Admin Dashboard den skrivebeskyttet |
| `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` | `twilio.letProjectsChooseCallVoice` | Valgfrit: `true` eller `false`, om hvert projekt vælger sin egen stemme, som i [Projekter, der vælger deres egen stemme](#projekter-der-vælger-deres-egen-stemme). Den læses med eller uden `GLOBAL_TWILIO_ACCOUNT_SID`, og så længe den er angivet, viser **Lad projekter vælge stemmen til deres opkald** i Admin Dashboard den låst |

Med Helm angiver du dem under `twilio` i dine values. For at holde auth-tokenet ude af de values, Helm gemmer med hver release, lægger du det i en Secret, du selv administrerer, og angiver den Secret i `twilio.existingSecret.name`:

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

Sæt telefonnumre i anførselstegn i en values-fil, og angiv dem med `--set-string` i stedet for `--set`: uden anførselstegn er `+14155550100` et tal, som chartet afviser. Chartet afviser også andre `twilio`-værdier uden `twilio.accountSid` (alle undtagen `twilio.callVoice` og `twilio.letProjectsChooseCallVoice`, som gælder, uanset hvem der angiver kontoen), et Account SID uden auth-token, et auth-token, der er angivet både i `twilio.authToken` og i en Secret, en `twilio.callVoice`, der ikke er en af stemmerne, og en `twilio.letProjectsChooseCallVoice`, der ikke er `true` eller `false`. Med Terraform angiver du de samme værdier på en `helm_release`, med auth-tokenet som en følsom værdi.

Med Docker Compose angiver du `GLOBAL_TWILIO_`-indstillingerne i `config.env` og kører derefter `npm run start` for at genskabe containerne.

OneUptime læser variablerne, når den starter. Hvis en af dem er forkert, for eksempel et telefonnummer, som OneUptime ikke kan læse, eller et manglende auth-token, sender kontoen ingen SMS'er og foretager ingen opkald, før det er rettet; serverens log, **Admin Dashboard > Indstillinger > Opkald og SMS** og tjeklisten på `/admin/setup` nævner variablen. En `GLOBAL_TWILIO_CALL_VOICE`, der ikke navngiver en stemme, som OneUptime tilbyder, stopper ingen opkald: opkald taler med kontoens standardstemme, indtil den er rettet, og de samme tre steder nævner den. En `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE`, der hverken er `true` eller `false`, lader intet projekt vælge sin stemme, indtil den er rettet, og de samme tre steder nævner også den. Auth-tokenet vises aldrig. For at ændre kontoen ændrer du variablerne og genstarter OneUptime: Admin Dashboard ændrer den ikke.

### Administrer projektkonfigurationer med Terraform

En projektkonfiguration er også ressourcen `oneuptime_call_and_sms_config` i [Terraform-provideren](/docs/terraform/index), og en datakilde med samme navn læser en. Auth Token er følsomt, så planer, logs og output viser det aldrig. Giv det videre i en følsom variabel:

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

- **Projektstandard.** Terraform gør kun en konfiguration til projektets standard med `is_project_default = true`. Udelades den, sender Terraform `false`, så et projekts første konfiguration bliver ikke standard, som den gør i dashboardet. Sæt den på én konfiguration for hver slags besked: to med samme `used_for`, der begge sætter den, tager standarden fra hinanden ved hver apply. OneUptime sætter `is_project_default_for_sms` og `is_project_default_for_calls`, som Terraform kun læser.
- **Telefonnumre.** Skriv hvert nummer med `+` og landekoden. Mellemrum, bindestreger, punktummer og parenteser mellem cifrene er fint: OneUptime gemmer `+1 415 555 0100` som `+14155550100`, og Terraform læser det som det nummer, du skrev, så en plan viser ingen ændringer.
- **API-nøgle.** Den nøgle, Terraform bruger, skal kunne læse Auth Token: **Projektejer**, **Projektadministrator** eller **Read Call and SMS** i en brugerdefineret rolle, ud over at oprette og redigere konfigurationer. Med en nøgle, der ikke kan, mislykkes læsningen af konfigurationen, og fejlen siger, hvem der må læse tokenet.
- **Referencer.** `call_sms_config_id` på en statusside og `project_call_sms_config_id` på en indgående opkaldspolitik tager konfigurationens `id`.

### Separate numre til opkald og SMS

Et Twilio-nummer kan foretage opkald og sende SMS, eller kun det ene af dem, og i nogle lande kan intet nummer begge dele: nationale numre kan være kun til tale, mens SMS kræver et mobilnummer. En konfiguration, et projekts eller installationens, kan angive numre til SMS under **Flere felter**:

| Felt | Hvad der sendes fra det |
| --- | --- |
| **Twilio primært telefonnummer** | Opkald, og SMS, så længe der ikke er angivet SMS-numre |
| **Twilio sekundære telefonnumre** | Opkald, og SMS, så længe der ikke er angivet SMS-numre, til modtagere i hvert nummers land |
| **Twilio SMS-telefonnumre** | Hver SMS, når de er angivet: fra nummeret i modtagerens land, ellers fra det første |

Hvis dit nummer kun kan foretage opkald, så behold det som **Twilio primært telefonnummer**, og angiv et nummer, der kan sende SMS, for eksempel et mobilnummer, under **Twilio SMS-telefonnumre**. Så snart en konfiguration angiver SMS-numre, sendes ingen SMS fra dens andre numre, så angiv alle de numre, der skal sende SMS.

En konfiguration uden SMS-numre sender SMS fra de samme numre som opkald, som hidtil. **Send test-SMS** og **Send testopkald** går ud fra det nummer, en rigtig SMS eller et rigtigt opkald til samme modtager ville gå ud fra. Hvis Twilio afviser en SMS med fejl 21606, kan nummeret ikke sende SMS: tilføj et, der kan, under **Twilio SMS-telefonnumre**.

> [!NOTE]
> Hvilke numre der kan sende SMS, og om en afsender først skal registreres, varierer fra land til land: hvor registrering kræves, kan en SMS fra et uregistreret nummer blive blokeret eller markeret som spam. Før du regner med et nummer, så tjek [Twilios SMS-retningslinjer](https://www.twilio.com/en-us/guidelines/sms) for hvert land, du sender til.

### En konto kun til SMS eller kun til opkald

En konto, du kun bruger til SMS eller kun til opkald, behøver intet nummer til det andet. Vælg det under **Brug denne konto til**, så beder formularen kun om de numre, som valget kræver:

| Valg | Numre, det kræver | Hvad den aldrig sender |
| --- | --- | --- |
| **Opkald og SMS** | **Twilio primært telefonnummer** | Intet |
| **Kun SMS** | **Twilio SMS-telefonnumre** | Opkald |
| **Kun opkald** | **Twilio primært telefonnummer** | SMS |

Et projekt har en standard for SMS og en standard for opkald, og en konfiguration er standard for det, den sender. I en konfigurations rækkemenu gør **Indstil som projektstandard for SMS** eller **Indstil som projektstandard for opkald** den til standard for det, den sender, og lader den anden standard være, som den er, så en konfiguration sat til **Kun SMS** og en sat til **Kun opkald** kan begge være standard. En konfiguration sat til **Opkald og SMS** tager begge dele. Kolonnen **Projektstandard** viser, hvad hver konfiguration er standard for, og **Stop med at bruge som projektstandard** i rækkemenuen afslutter det.

Det, som ingen standard sender, går ud, som det ville uden en konfiguration: så længe den eneste standard er sat til **Kun SMS**, går opkald til projektets medlemmer gennem konfigurationen for hele installationen. Kan ingen konfiguration sende en besked, står der i beskedens log, at projektets konfiguration ikke bruges til den, og hvem der kan ændre det.

Statussider tilbyder kun de konfigurationer, der sender SMS, og **Send test-SMS** og **Send testopkald** vises kun for det, en konfiguration sender. Alle eksisterende konfigurationer er som før sat til **Opkald og SMS**. Gennem API'et og Terraform er valget feltet `usedFor`, og en konfiguration uden de numre, dens valg kræver, afvises.

### Den stemme, opkaldene taler med

Opkald taler med den stemme, din Twilio-konto bruger som standard: Twilios gratis Basic-stemme, medmindre du har valgt en anden i Twilio Console. Ifølge Twilio er Basic-stemmerne ikke beregnet til brug i produktion, så hver konto kan i stedet tale med en af disse neurale stemmer. Stemmen til kontoen for hele installationen vælger du i kortet **Stemme til opkald** på **Admin Dashboard > Indstillinger > Opkald og SMS**, og stemmen til en projektkonfiguration i **Stemme til opkald** under **Flere felter**. For at angive stemmen til kontoen for hele installationen fra kode bruger du `GLOBAL_TWILIO_CALL_VOICE` (`twilio.callVoice` med Helm): se [Angiv kontoen for hele installationen med miljøvariabler](#angiv-kontoen-for-hele-installationen-med-miljøvariabler).

| Stemme | Udbyder | Sådan lyder den |
| --- | --- | --- |
| `Polly.Joanna-Neural` | Amazon Polly | Amerikansk engelsk, kvindelig stemme |
| `Polly.Matthew-Neural` | Amazon Polly | Amerikansk engelsk, mandlig stemme |
| `Polly.Amy-Neural` | Amazon Polly | Britisk engelsk, kvindelig stemme |
| `Polly.Brian-Neural` | Amazon Polly | Britisk engelsk, mandlig stemme |
| `Google.en-US-Neural2-F` | Google | Amerikansk engelsk, kvindelig stemme |
| `Google.en-US-Neural2-J` | Google | Amerikansk engelsk, mandlig stemme |

Alle opkald gennem kontoen taler med denne stemme: vagtopkald og svaret på den tast, du trykker på, beskeden, der lægges på telefonsvareren, bekræftelseskoder, **Send testopkald** og velkomstbeskederne i en politik for indgående opkald. Med disse stemmer staves et nummer som `INC-42` med SSML, hvilket lyder mere naturligt end de bogstaver med mellemrum, som andre stemmer får. Twilio tager betaling for disse stemmer på den konto, der foretager opkaldet: $0.0032 for hver 100 tegn i november 2026, under 3 amerikanske cent for et vagtopkald på ethvert sprog. Se [Twilios priser på taleopkald](https://www.twilio.com/en-us/voice/pricing/us). Lad **Stemme til opkald** være tom for at beholde kontoens standardstemme. Gennem API'et og Terraform er stemmen feltet `twilioCallVoice`, og en stemme, der ikke står i tabellen, afvises.

#### Opkald på andre sprog

Et vagtopkald til en, der bruger OneUptime på et andet sprog, er på det sprog, når kontoen taler med en af stemmerne ovenfor: ordene er skrevet på sproget, og en stemme på sproget siger dem, en kvindestemme, hvis kontoen taler med en kvindestemme, og en mandsstemme, hvis den taler med en mandsstemme. Opfordringen til at trykke, detaljerne, der gentages, når der ikke trykkes på nogen tast, svaret på en forkert tast og svarene på tasterne er alle på sproget, og tasterne forbliver 1 og 2. Det er disse stemmer fra Twilios liste over neurale stemmer, tjekket den 27. november 2026; de koster det samme som stemmerne ovenfor:

| Sprog | Kvindestemme | Mandsstemme |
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
| Traditionelt kinesisk | `Google.cmn-TW-Wavenet-A` | `Google.cmn-TW-Wavenet-B` |
| Hindi | `Polly.Kajal-Neural` | `Google.hi-IN-Neural2-B` |
| Arabisk | `Google.ar-XA-Wavenet-A` | `Google.ar-XA-Wavenet-B` |
| Persisk | Ingen: opkald er på engelsk | Ingen: opkald er på engelsk |

Hverken Amazon Polly eller Google har en persisk stemme, så et opkald til en, der bruger OneUptime på persisk, er på engelsk, ligesom alle opkald gennem en konto, der beholder sin standardstemme, som kun taler engelsk. Et opkalds log gemmer, hvad opkaldet sagde, på det sprog, det sagde det på. Opkaldet, der bekræfter et telefonnummer, er også på sproget hos den person, nummeret tilhører: det siger sin kode ét ciffer ad gangen, med en pause mellem cifrene, tre gange. Det samme gælder **Send testopkald** og testopkaldet på **Admin Dashboard > Indstillinger > Opkald og SMS**, på sproget hos den person, der sender dem. Velkomstbeskederne i en politik for indgående opkald tales på det sprog, som dens team siger, de er skrevet på, af sprogets stemme af samme slags som kontoens: se [Beskeder på dit sprog](/docs/on-call/incoming-call-policy#beskeder-på-dit-sprog). Gennem din egen [SMS- og opkaldsgateway](/docs/self-hosted/sms-and-call-gateway) får et opkald sine ord på engelsk og på personens sprog, persisk medregnet, og din gateway vælger stemmen.

#### Projekter, der vælger deres egen stemme

På en selvhostet installation kan en masteradministrator lade hvert projekt vælge stemmen til sine opkald gennem kontoen for hele installationen: slå **Lad projekter vælge stemmen til deres opkald** til i kortet **Projekternes stemmer** på **Admin Dashboard > Indstillinger > Opkald og SMS**. En **Projektejer** eller **Projektadministrator** vælger den derefter i kortet **Stemme til opkald** under **Yderligere indstillinger** på **Projektindstillinger > Notifikationer > Notifikationskanaler**, og et projekt, der ikke vælger nogen, taler med installationens stemme. Twilio tager betaling for hvert projekts stemme på kontoen for hele installationen, så kontakten starter slået fra, og slår du den fra, får alle projekter installationens stemme igen. OneUptime Cloud tilbyder det ikke: vælg en stemme med din egen projektkonfiguration. Gennem API'et er stemmen projektets felt `callVoice`, som afvises, mens kontakten er slået fra. For at angive kontakten fra kode sætter du `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` (`twilio.letProjectsChooseCallVoice` med Helm) til `true` eller `false`: så længe den er angivet, vises kontakten låst med variablens navn og kan kun ændres der.

### Telefonsvarer ved vagtopkald

For Twilio er et opkald, som telefonsvareren tager, besvaret, ligesom et opkald, en person tager. Derfor spørger hvert vagtopkald Twilio i baggrunden, om en person eller telefonsvareren tog det, med [telefonsvarergenkendelse](https://www.twilio.com/docs/voice/answering-machine-detection): Den, der tager telefonen, hører alarmen med det samme. Et opkald, som telefonsvareren tager, tæller som ubesvaret, ligesom et opkald, der ringer ud, og alarmen fortsætter som ved et ubesvaret opkald. Så snart velkomstbeskeden slutter, lægger OneUptime en kort besked med det, opkaldet sagde. Opkaldets log siger, om der blev lagt en besked, og det gør hændelsens feed også: "Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3. It went to voicemail, and a message was left."

Twilio tager betaling for telefonsvarergenkendelse for hvert besvaret opkald, det tjekker, på den konto, der foretager opkaldet: hele installationens konto eller projektets egen konfiguration. Den er slået til for alle projekter. Slå **Telefonsvarer ved vagtopkald** fra under **Yderligere indstillinger** på **Projektindstillinger > Notifikationer > Notifikationskanaler** for at slå den fra: Et opkald, som telefonsvareren tager, tæller så som besvaret, som før. **Send testopkald** og indgående opkald tjekkes aldrig. Ligesom opkaldsresultater kræver den, at Twilio kan nå din server: se det næste afsnit.

## 3. Konfigurer netværksadgang

Afsendelse virker med udgående adgang alene. Leveringsopdateringer, opkaldsresultater, kvittering via tastaturet og indgående opkald kræver, at Twilio kan nå din server.

```mermaid title="Udgående afsendelser, indgående callbacks"
sequenceDiagram
    participant O as OneUptime
    participant T as Twilio
    participant P as Responderens telefon
    O->>T: Sender en SMS eller<br/>starter et opkald
    T->>P: SMS eller stemmeopkald
    T-->>O: Callback med SMS'ens<br/>leveringsstatus
    P->>T: Trykker 1 for<br/>at kvittere
    T-->>O: Callback med<br/>tastaturinput
```

En privat installation skal have DNS-opslag og udgående HTTPS over TCP 443 til Twilio for at indsende SMS og opkald. Twilio anbefaler at tillade udgående HTTPS til `*.twilio.com`, fordi API-adresserne er dynamiske; se [Twilios IP-adresser](https://help.twilio.com/articles/115015934048-All-About-Twilio-IP-Addresses). Anvend det på udgående trafik fra OneUptime-applikationens workload, herunder Kubernetes-NetworkPolicies og eksterne firewalls.

Indgående adgang afhænger af funktionen:

| Funktion | Skal Twilio kunne nå OneUptime? |
| --- | --- |
| Indsendelse af SMS | Nej. Opdateringer af leveringsstatus kræver dog et callback. |
| Et simpelt teststemmeopkald | Nej. OneUptime sender de talte instruktioner med i den udgående API-anmodning. |
| Vide, om et vagtopkald blev besvaret | Ja. Twilio melder, hvordan hvert opkald endte, og om en person eller telefonsvareren tog det, så hændelsens feed kan sige, når en vagthavende ikke svarede. Opkald sendes stadig uden det. |
| Tryk 1 for at kvittere for en vagtalarm | Ja. Twilio sender tastaturinputtet til OneUptime. |
| Politikker for indgående opkald | Ja. Twilio henter opkaldsinstruktioner og rapporterer resultaterne af opkaldet. |

Det er de eksterne stier gennem OneUptimes Nginx-gateway. Pladsholderne er forskellige for hver notifikation:

| Metode | Sti | Formål |
| --- | --- | --- |
| POST | `/notification/sms/status-callback/:smsLogId/:token` | SMS'ens leveringsstatus |
| POST | `/notification/call/status-callback/:callLogId/:token` | Opkaldsresultat |
| POST | `/notification/call/amd-callback/:callLogId/:token` | Om en person eller telefonsvareren tog et vagtopkald |
| POST | `/api/user-notification-log-timeline/call/gather-input/:itemId?token=...` | Kvittering via tastaturet |
| POST | `/notification/incoming-call/voice` | Valgfrie instruktioner til indgående opkald |
| POST | `/notification/incoming-call/dial-status/:callLogId/:callLogItemId` | Valgfrie resultater af routing af indgående opkald |
| POST | `/notification/incoming-call/ended` | Valgfri afslutning af et indgående opkald |

OneUptime genererer automatisk URL'erne til SMS, opkaldsresultater og kvittering. Erstat ikke deres tokens med en fast webhook-URL. For indgående opkald følger du [politikker for indgående opkald](/docs/on-call/incoming-call-policy), der konfigurerer nummerets webhook, når du tilknytter et nummer.

Twilio kræver [offentligt tilgængelige webhook-URL'er](https://www.twilio.com/docs/usage/webhooks/webhooks-overview). Brug et offentligt betroet TLS-certifikat, og bevar den oprindelige vært, protokol, sti, forespørgselsparametre, body og headeren `X-Twilio-Signature` gennem proxyer. Hvert callback i tabellen kontrollerer Twilios signatur, som er lavet med Auth Token for den Twilio-konto, der sendte SMS'en eller foretog opkaldet: projektets Twilio-konfiguration eller kontoen for hele installationen. Callbackene for SMS-levering, opkaldsresultat og telefonsvarer kontrollerer også tokenet i deres URL, og kvittering via tastaturet det signerede token i forespørgslen: signaturen viser, at en anmodning kommer fra Twilio, og tokenet, hvilken SMS eller hvilket opkald den handler om. Et callback, hvis signatur ikke passer, afvises med 403 og ændrer intet. Afslør ikke tokens i delte logs eller skærmbilleder. Se [Twilios webhook-sikkerhed](https://www.twilio.com/docs/usage/webhooks/webhooks-security).

> [!IMPORTANT]
> Twilio signerer præcis den URL, det kalder, og hver parameter, det sender, så OneUptime afviser et callback, som en proxy har ændret undervejs, og så holder status for SMS-levering, opkaldsresultater og kvittering via tastaturet op med at blive opdateret. Kontrollér, at hver proxy mellem Twilio og OneUptime sender stien, forespørgselsstrengen, body og headeren `X-Twilio-Signature` uændret videre, uden omdirigering. OneUptime kontrollerer signaturen mod den URL, som `HOST` og `HTTP_PROTOCOL` danner, og mod den, som anmodningens headere `Host`, `X-Forwarded-Host` og `X-Forwarded-Proto` angiver, så det er nok, at én af dem er den offentlige URL, Twilio kaldte. Når OneUptime afviser et callback, har serverens log en linje, hvis besked begynder med `Twilio callback refused` og fortæller hvorfor, uden tokens eller Auth Token, på alle logniveauer, medmindre logning er slået fra. Hver slags callback får højst én sådan linje i minuttet med, hvor mange af den slags der blev afvist, så en proxy, der ødelægger alle callbacks, ikke oversvømmer loggen.

OneUptime-tilstand i Admin Dashboard siger, når Twilios callbacks bliver afvist eller ikke når frem, og det gør doctor også. "Twilio-callbacks afvist" er ét fund for hver slags callback, OneUptime har afvist det seneste døgn: tastetryk, opkaldsstatusser, meldinger fra telefonsvarere eller leveringsstatusser for SMS. Det siger, hvor mange der blev afvist, hvornår det seneste var, og hvorfor, uden tokens eller Auth Token, og det forsvinder et døgn efter den seneste afvisning: et callback af den slags, der er taget imod siden, fjerner det ikke, da ét projekts callbacks stadig kan blive afvist, mens andres kommer igennem. "Twilio-callbacks når ikke frem til denne server" siger, at 10 eller flere SMS'er og opkald, der er sendt gennem Twilio det seneste døgn, har ventet mere end 30 minutter på deres status, og at intet callback er kommet, efter at den nyeste af dem blev sendt: SMS'erne bliver stående på Sender og opkaldene på Ringer op. Det forsvinder, så snart callbacks når frem igen. Hvert af dem er en advarsel og noget, der skal rettes, mens vagtopkald går ud gennem Twilio, da det så ikke virker at trykke 1 for at kvittere. Et afvist tastetryk skal altid rettes: det var en vagthavende, der kvitterede. Afviste callbacks peger på en proxy, der ændrer dem, eller på, at værten, protokollen eller Auth Token er ændret mellem en afsendelse og dens callbacks, som noten ovenfor siger. Callbacks, der aldrig når frem, peger på en server, Twilio ikke kan nå: udgiv den, som næste afsnit viser. Supportpakken rummer tallene for hver slags callback, og hvor mange SMS'er og opkald der stadig venter.

### Udgiv callbacks fra en privat installation

:::steps
1. Udgiv DNS for dit OneUptime-værtsnavn, for eksempel `oneuptime.example.com`, så det peger på en reverse proxy eller load balancer, der kan nås fra internettet. Tillad indgående TCP 443, og konfigurer et offentligt betroet certifikat med den fulde kæde. En privat IP, DNS, der kun virker internt, eller en administrators VPN-forbindelse giver ikke Twilio forbindelse.
2. Giv gatewayen en netværksrute til OneUptimes private ingress, direkte eller gennem dit eget site-to-site-VPN eller private link. Tillad tjenestens upstream-port. En Kubernetes-tjeneste af typen `ClusterIP` kræver en tilgængelig ingress eller en anden rute fra gatewayen. Hold databaser og andre interne tjenester private.
3. Udgiv kun de callback-stier fra tabellen ovenfor, som du bruger. Send dem videre gennem OneUptimes Nginx-gateway, der knytter det eksterne præfiks `/notification` til applikationen. Bevar `/api` på ruten til kvittering via tastaturet. Bevar HTTP-metoden og anmodningens data; omdiriger ikke til en anden URL. Bevar den offentlige `Host`, og sæt betroede videresendelses-headere for den offentlige vært og HTTPS-skemaet på din proxy.
4. Undtag disse ruter fra browser-SSO, CAPTCHA og proxyens loginsider. Lad OneUptimes callback-godkendelse være slået til. Begræns adgangen til den private oprindelse til gatewayen og godkendte interne klienter.
5. Sæt `HOST=oneuptime.example.com` og `HTTP_PROTOCOL=https` i Docker Composes `config.env`, eller `host: oneuptime.example.com` og `httpProtocol: https` i Helm-values. Anvend ændringen i installationen, og vent, til applikationen er genstartet. Indstillingerne genererer URL'er; de opretter hverken DNS, certifikater eller firewallregler. OneUptime har ingen separat indstilling til et værtsnavn for Twilio-callbacks. Hvis værtsnavnet ændres, så opdater også webhooken på eksisterende Twilio-telefonnumre.
:::

Dashboardet kan blive på en privat ingress: Med split DNS slår medarbejderne det samme værtsnavn op til den ingress gennem firmanetværket eller VPN'en, mens Twilio slår det op til gatewayen. Lever et certifikat, der er gyldigt for værtsnavnet, ad begge veje. OneUptimes [indstillinger for adgang til private netværk](/docs/self-hosted/private-network-access) styrer udgående anmodninger til interne tjenester; `ALLOW_PRIVATE_NETWORK_WEBHOOKS` udgiver ikke et indgående endpoint.

### IP-begrænsninger og installationer uden indgående adgang

De almindelige kildeadresser for Twilios webhooks ændrer sig, så brug ikke SIP- eller medie-IP-intervaller som allowlist for callbacks. Kvalificerede Twilio-udgaver tilbyder [Static Proxy for Webhooks](https://www.twilio.com/docs/iam/twilio-editions/twilio-static-proxy). Bekræft, at din udgave er kvalificeret, og hvilke produkter der understøttes, og konfigurer din firewall med de intervaller, Twilio aktuelt offentliggør; bliv ved med at validere callbacks, også når du bruger det.

> [!WARNING]
> Hvis en politik forbyder indgående forbindelser, kan indsendelse af SMS og simpel indbygget afspilning af stemme virke med udgående HTTPS. Opdateringer af SMS-levering, opkaldsresultater, kvittering via tastaturet og routing af indgående opkald kan ikke virke uden tilgængelige callbacks. En fuldstændig afskåret installation kan ikke bruge Twilio.

Til udvikling beskriver Twilios [vejledning i test af webhooks](https://www.twilio.com/docs/usage/webhooks/webhook-testing) brugen af en offentlig tunnel: Send den videre til en proxy, der kun tillader de nødvendige ruter, konfigurer det værtsnavn, du får, som ovenfor, og stop tunnelen efter testen. En tunnel åbner stadig for indgående adgang.

## 4. Test levering og callbacks hver for sig

:::steps
1. Kontrollér uden for firmanetværket og VPN'en, at callback-værtsnavnet slås op til den offentlige gateway og leverer et gyldigt TLS-certifikat. En GET fra browseren tester ikke disse POST-callbacks.
2. Brug **Send test-SMS** og **Send testopkald** på projektets Twilio-konfiguration. Bekræft modtagelsen på destinationstelefonen. Begge kræver tilladelse til at tilføje Twilio-konfigurationer: **Projektejer**, **Projektadministrator** eller **Create Call and SMS** og **Read Call and SMS** i en brugerdefineret rolle. Én person kan sende 20 test i timen, testtilkald medregnet.
3. Konfigurer brugerens bekræftede SMS- eller opkaldskontakt og notifikationsregler, og udløs derefter en kontrolleret vagtalarm. Tryk 1, og bekræft kvitteringen i OneUptime. Hvis du bruger politikker for indgående opkald, så ring til det konfigurerede nummer, og tjek dets routing og opkaldslog.
4. Bekræft SMS'ens leveringsstatus i OneUptime, under [Notifikationslogs](/docs/notifications/notification-logs), og i Twilios beskedlogs. En accepteret afsendelse er ikke bevis for levering; [Twilio rapporterer senere statusændringer via callbacks](https://www.twilio.com/docs/messaging/guides/track-outbound-message-status).
:::

For installationens fælles konto venter test-SMS'en på siden Serveropsætning i Admin Dashboard op til 20 sekunder på, at Twilio siger, hvordan SMS'en endte. Den siger, at SMS'en blev leveret, eller at den ikke blev, og hvorfor: f.eks. Twilio-fejl 30034, når afsendernummeret ikke er registreret til A2P 10DLC, som amerikanske teleselskaber kræver. Når Twilio intet siger inden da, siger den, at Twilio tog imod SMS'en, som før.

Admin Dashboard følger også, hvad Twilios callbacks siger om den fælles kontos SMS'er og opkald, efter at Twilio har taget imod dem. Den siger, at SMS fejler, når fem af dem ender ikke leveret inden for en time af en årsag hos afsendernummeret eller kontoen, f.eks. 30034, eller når de ender ikke leveret uden klar årsag til tre eller flere numre. Årsagen giver Twilios fejlkode, og hvad den betyder: for 30034 skal du registrere afsendernummeret til A2P 10DLC i Twilio Console. Én telefon, der er slukket eller ikke kan modtage SMS, tæller ikke. SMS regnes for at virke igen, så snart en SMS fra det nummer bliver leveret: SMS'er, som Twilio bliver ved med at tage imod, afslutter det ikke. Når operatørerne der, hvor de skulle hen, afviste dem, som ved 30034, skal den leverede SMS gå til et nummer med samme landekode, for eksempel +1 for USA og Canada: en SMS leveret til et andet land afslutter det ikke. SMS'er og opkald gennem et projekts egen Twilio-konfiguration ændrer aldrig, hvad Admin Dashboard siger. Én gang om dagen, og inden for fem minutter efter at indstillingerne er gemt, læser OneUptime også den fælles konto fra Twilio uden at sende noget. Når Twilio afviser dens Account SID og Auth Token (Twilio-fejl 20003) eller siger, at kontoen er suspenderet eller lukket, regnes SMS og opkald for at fejle med Twilios ord, indtil et senere tjek eller en SMS kommer igennem, og siden Serveropsætning siger, hvornår loginoplysningerne sidst blev tjekket.

| Symptom | Hvor du skal kigge |
| --- | --- |
| Intet bliver sendt | Legitimationsoplysninger, nummerets funktioner, kontoens begrænsninger og den udgående forbindelse. |
| Twilio afviser SMS med fejl 21606 | Nummeret kan ikke sende SMS. Tilføj et, der kan, under **Twilio SMS-telefonnumre**: se [Separate numre til opkald og SMS](#separate-numre-til-opkald-og-sms). |
| Opkald eller SMS går gennem en anden konto end projektets | Ingen konfiguration er projektets standard for dem: kolonnen **Projektstandard** viser, hvad hver konfiguration er standard for. Se [En konto kun til SMS eller kun til opkald](#en-konto-kun-til-sms-eller-kun-til-opkald). |
| SMS'en eller opkaldet kommer frem, men status eller kvittering opdateres ikke | Callback-URL'en og logs fra den offentlige ingress. Twilios [vejledning om fejl ved HTTP-hentning](https://www.twilio.com/docs/api/errors/11200) hjælper med utilgængelige callbacks, TLS-problemer og HTTP-fejl. Et 403 betyder, at OneUptime afviste callbacket: serverens log fortæller hvorfor, i en linje, hvis besked begynder med `Twilio callback refused`, højst én gang i minuttet for hver slags callback. OneUptime-tilstand i Admin Dashboard siger, når callbacks bliver afvist eller ikke når frem. |

Et vellykket testopkald alene beviser ikke, at callbacks kan nås.

### Når et projekts konfiguration holder op med at sende

SMS og opkald til et projekts medlemmer går gennem dets standardkonfiguration og falder aldrig tilbage til installationens fælles konto, så en konfiguration, hvis Twilio-konto afviser dem, f.eks. efter at dens **Auth Token** er blevet roteret, eller kontoen er blevet suspenderet, stopper dem. OneUptime holder styr på, hvordan de beskeder, der blev sendt gennem hver projektkonfiguration, gik, og siger, når den holder op med at virke:

- Kolonnen **Status** i tabellen **Twilio-konfiguration** siger **Fejler**, siden hvornår, og hvad der stoppede: SMS, opkald eller begge. For en Twilio-fejl, OneUptime kender, siger den, hvad fejlen betyder, og hvad du skal gøre, og Twilios egne ord og fejlkode står under **Detaljer**. Kun en **Projektejer**, en **Projektadministrator** eller en person med **Read Call and SMS** i en brugerdefineret rolle ser kolonnen.
- **Opsætningens tilstand** viser konfigurationen under **Tilkald når ikke frem**, og **Åbn Twilio-konfiguration** åbner dens tabel.
- Projektejerne får én e-mail, hver gang den begynder at fejle.
- De paneler, der siger, om tilkald kan nå projektets medlemmer via SMS eller opkald, f.eks. den guidede opsætning af vagter, siger, at de ikke kan, også på OneUptime Cloud.

En afvisning af én modtager, f.eks. et nummer, der ikke findes (Twilio-fejl 21211), siger intet om konfigurationen og lader den være, som den er. At Twilio beder om at sætte tempoet ned, en fejl hos Twilio eller slet intet svar fra Twilio markerer den først som fejlende, når det har varet i 15 minutter. Den næste SMS eller det næste opkald, der sendes gennem den, også en test, rydder alt dette, og det gør det også at gemme dens konto, Auth Token, numre, eller hvad den bruges til.

## 5. Bekræft teammedlemmers telefonnumre

Når du tilføjer et telefonnummer til SMS eller opkald, sendes dets bekræftelseskode med det samme, og bekræftelsesdialogen åbnes. Den viser, hvornår koden blev sendt, og hvor længe den gælder, og sender en ny kode på opfordring, højst én gang i minuttet. Intet skal sendes igen, før du bekræfter.

Når der ikke kan sendes en kode, fortæller dialogen hvorfor i stedet for at påstå, at en kode er sendt: for eksempel at der ikke er konfigureret en Twilio-konto, så længe der hverken findes en standardkonfiguration for projektet eller konfigurationen for hele installationen ovenfor. Et nummer, hvis første kode ikke kan sendes, tilføjes ikke, og formularen viser årsagen, for eksempel at Twilio afviser et destinationsland.

Et nummer, der er bekræftet til SMS, er også bekræftet til opkald, uden en ny kode. Bekræftelse via opkald bekræfter ikke SMS, fordi et nummer, der tager imod opkald, som en fastnettelefon, ikke altid kan modtage sms'er. Hvis Twilio accepterer en kode, der aldrig når frem, viser projektets SMS-log dens leveringsstatus.

SMS'en med koden er på det sprog, personen bruger OneUptime på, ligesom opkaldet, med koden til sidst som almindelige cifre. Den fylder én SMS på alle sprog: en, der er skrevet med latinske bogstaver, sendes i GSM-7-alfabetet, så nogle få accenter, som spansks ó, udelades, og en på en anden skrift, som russisk eller japansk, i Unicode.

En masteradministrator kan lade et tilkald nå et nummer til SMS eller opkald, som en **Projektejer** eller **Projektadministrator** har tilføjet for en kollega, før ejeren bekræfter det: slå **Tillad tilkald til administrator-tilføjede telefonnumre før bekræftelse** til i kortet **Bekræftelse af telefonnumre tilføjet af administrator** under **Yderligere indstillinger** på **Admin Dashboard > Indstillinger > Opkald og SMS**. Der sendes så ingen kode, når sådan et nummer tilføjes, og det kan uden at vente komme på et trin i personens Sådan når man mig, markeret som ikke bekræftet, indtil personen bekræfter det: se [En kollegas regler](/docs/notifications/on-call-rules#en-kollegas-regler). Kontakten starter slået fra, og mens den er slået fra, når et tilkald kun et nummer, når ejeren har bekræftet det. OneUptime Cloud tilbyder det ikke.

## Næste trin

:::cards
- [Politik for indgående opkald](/docs/on-call/incoming-call-policy): Lad opkald via et Twilio-nummer nå dine vagthavende ingeniører.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Bestem, hvem der tilkaldes på hvert niveau, via SMS, opkald eller en anden metode.
- [SMS- og opkaldsgateway](/docs/self-hosted/sms-and-call-gateway): Send SMS og opkald gennem din egen udbyder i stedet for Twilio.
- [SMTP](/docs/emails/smtp): Send også e-mail gennem din egen mailserver.
- [Adgang til private netværk](/docs/self-hosted/private-network-access): Lad arbejdsgange og webhooks nå interne værktøjer.
- [Metrikker for notifikationslevering](/docs/self-hosted/notification-delivery-metrics): Mål, hvor mange SMS'er og opkald der når frem til Twilio og telefonen.
:::
