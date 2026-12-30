# Twilio-integratie

Een zelf gehoste OneUptime verstuurt sms- en spraakmeldingen via uw eigen Twilio-account, en u betaalt Twilio rechtstreeks. U slaat de Twilio-inloggegevens op in het dashboard van OneUptime, voor één project of voor de hele installatie. Een installatie die vanuit code wordt uitgerold, kan het account voor de hele installatie in plaats daarvan instellen met omgevingsvariabelen, die de Helm-chart en Docker Compose doorgeven: zie [Het account voor de hele installatie instellen met omgevingsvariabelen](#het-account-voor-de-hele-installatie-instellen-met-omgevingsvariabelen).

> [!NOTE]
> Een oude migratie importeerde eenmalig `TWILIO_ACCOUNT_SID`, `TWILIO_AUTH_TOKEN` en `TWILIO_PHONE_NUMBER`; die variabelen wijzigen werkt de inloggegevens van een bestaande installatie niet bij. De `GLOBAL_TWILIO_`-variabelen hieronder wel.

:::cards
- [Bereid uw Twilio-account voor](#1-bereid-uw-twilio-account-voor): Inloggegevens, een telefoonnummer en de limieten van het account.
- [Sla de inloggegevens op](#2-sla-de-inloggegevens-op-in-oneuptime): Voor één project, of voor de hele installatie.
- [Configureer netwerktoegang](#3-configureer-netwerktoegang): Wat Twilio op uw server moet kunnen bereiken, en wanneer.
- [Verifieer telefoonnummers](#5-telefoonnummers-van-teamleden-verifiëren): Hoe de nummers van teamleden worden geverifieerd.
:::

## 1. Bereid uw Twilio-account voor

:::steps
### Kopieer uw inloggegevens

Open de [Twilio Console](https://console.twilio.com/) en kopieer uw **Account SID** en **Auth Token**.

### Neem een telefoonnummer

Neem een Twilio-telefoonnummer met de sms- en/of spraakmogelijkheden die u nodig hebt; de Twilio Console laat zien wat elk nummer kan. Gebruik voor afzender- en ontvangernummers het formaat E.164, met de landcode. Waar geen enkel nummer allebei kan, neemt u er een voor oproepen en een voor sms: zie [Aparte nummers voor oproepen en sms](#aparte-nummers-voor-oproepen-en-sms).

### Controleer de limieten van het account

Controleer het saldo van het account, de toestemmingen voor bestemmingslanden en de geldende vereisten voor afzenderregistratie. Proefaccounts hebben beperkingen voor ontvangers, regio's en meer, waardoor echte waarschuwingen van OneUptime kunnen mislukken; lees vóór het testen de [documentatie van Twilio over accounts en de proefperiode](https://www.twilio.com/docs/usage/tutorials/how-to-use-your-free-trial-account). Gebruik voor productie een opgewaardeerd account.
:::

## 2. Sla de inloggegevens op in OneUptime

Sla de inloggegevens op voor één project, of eenmalig voor de hele installatie:

| | Projectconfiguratie | Configuratie voor de hele installatie |
| --- | --- | --- |
| Waar | De kaart **Twilio-configuratie** onder **Meer instellingen** op **Projectinstellingen > Meldingen > Meldingskanalen** | **Admin Dashboard > Instellingen > Oproep en sms** |
| Wie kan het instellen | **Projecteigenaar**, **Projectbeheerder**, of **Create Call and SMS** in een aangepaste rol | Een master-admin |
| Wie het Auth Token kan lezen | **Projecteigenaar**, **Projectbeheerder**, of **Read Call and SMS** in een aangepaste rol. Anderen die de configuratie zien, zien de rest ervan; het token wordt versleuteld opgeslagen | Een master-admin |
| Gebruikt voor | Sms naar de leden van het project zolang het de projectstandaard voor sms is, oproepen naar hen zolang het de projectstandaard voor oproepen is, de statuspagina's waaraan het is toegewezen en het beleid voor inkomende oproepen dat het gebruikt | Sms en oproepen naar de leden van elk project dat er geen standaardconfiguratie voor heeft |

Zo voegt u een projectconfiguratie toe:

:::steps
1. Ga naar **Projectinstellingen > Meldingen > Meldingskanalen** en open **Meer instellingen**.
2. Kies in **Twilio-configuratie** de knop **Twilio-configuratie maken**.
3. Vul een naam in en kies bij **Dit account gebruiken voor** wat het account verstuurt: **Oproepen en sms**, **Alleen sms** of **Alleen oproepen**. Vul daarna **Twilio-account-SID**, **Twilio-authenticatietoken** en het nummer in waar die keuze om vraagt: **Twilio primair telefoonnummer** voor oproepen, of **Twilio sms-telefoonnummers** voor **Alleen sms**. Vul onder **Meer velden** eventueel door komma's gescheiden **Twilio secundaire telefoonnummers** in voor andere landen, en **Twilio sms-telefoonnummers** als uw nummers geen sms kunnen versturen.
4. **Instellen als projectstandaard** staat aan voor de eerste configuratie van het project, zodat de sms en oproepen naar de leden van het project, inclusief on-call-meldingen, er meteen na het opslaan via lopen. Zet het uit als dit account alleen voor statuspagina's of inkomende oproepen is. Een latere configuratie begint met de schakelaar uit: zet hem aan, of kies **Instellen als projectstandaard** in het rijmenu van de configuratie, om die berichten ernaartoe te verplaatsen. Een API-verzoek dat `isProjectDefault` weglaat, wordt op dezelfde manier behandeld. Voor een configuratie die alleen de sms of alleen de oproepen zou overnemen, zegt het menu welke: **Instellen als projectstandaard voor sms** of **Instellen als projectstandaard voor oproepen**.
5. Sla op. Een project heeft een standaard voor sms en een voor oproepen, dus een configuratie op **Alleen sms** en een op **Alleen oproepen** kunnen allebei de standaard zijn: zie [Een account alleen voor sms, of alleen voor oproepen](#een-account-alleen-voor-sms-of-alleen-voor-oproepen). Statuspagina's gebruiken de configuratie die expliciet aan elke statuspagina is toegewezen.

> [!IMPORTANT]
> **SMS** en **Telefoonoproepen** staan in elk project eerst uit, en zolang ze uit staan kan niemand in het project er een telefoonnummer voor toevoegen. Een Projecteigenaar, een **Factureringsbeheerder** of iemand met **Manage Billing** zet ze aan in de kaart **Meldingskanalen** op dezelfde pagina.
:::

Voor een standaard voor de hele installatie kan een beheerder in plaats daarvan **Admin Dashboard > Instellingen > Oproep en sms** openen, kiezen wat het account verstuurt, de Twilio-inloggegevens en telefoonnummers bewerken en opslaan. Meldingen aan leden gebruiken deze globale configuratie wanneer hun project geen standaard heeft. Houd het Auth Token geheim.

### Het account voor de hele installatie instellen met omgevingsvariabelen

Een nieuwe installatie kan starten met werkende sms en oproepen, zonder iets met de hand in te stellen: stel het account voor de hele installatie in met omgevingsvariabelen, vanuit Terraform of waarmee u OneUptime verder uitrolt. Zodra `GLOBAL_TWILIO_ACCOUNT_SID` is ingesteld, is het account het account dat de variabelen beschrijven. Het account dat in **Admin Dashboard > Instellingen > Oproep en sms** is opgeslagen, wordt niet gebruikt, en die pagina toont dit account alleen-lezen, elk veld met de variabele die het instelt. Laat `GLOBAL_TWILIO_ACCOUNT_SID` leeg om het account in plaats daarvan in het Admin Dashboard in te stellen. Projectconfiguraties veranderen niet.

| Variabele | Helm-waarde | Wat erin staat |
| --- | --- | --- |
| `GLOBAL_TWILIO_ACCOUNT_SID` | `twilio.accountSid` | De Account SID. Pas als die is ingesteld, leest OneUptime de andere variabelen |
| `GLOBAL_TWILIO_AUTH_TOKEN` | `twilio.authToken`, of een Secret die in `twilio.existingSecret.name` is genoemd | Het Auth Token |
| `GLOBAL_TWILIO_USED_FOR` | `twilio.usedFor` | `calls-and-sms` (ook als die leeg is), `sms-only` of `calls-only` |
| `GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER` | `twilio.primaryPhoneNumber` | Het nummer waarvandaan oproepen vertrekken, met landcode. Niet nodig voor `sms-only` |
| `GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS` | `twilio.secondaryPhoneNumbers` | Optioneel, gescheiden door komma's: nummers die voor ontvangers in hun land worden gebruikt in plaats van het primaire nummer |
| `GLOBAL_TWILIO_SMS_PHONE_NUMBERS` | `twilio.smsPhoneNumbers` | Door komma's gescheiden nummers waarvandaan elke sms vertrekt. Verplicht voor `sms-only` |
| `GLOBAL_TWILIO_CALL_VOICE` | `twilio.callVoice` | Optioneel: de stem waarmee oproepen spreken, een van de stemmen in [De stem waarmee oproepen spreken](#de-stem-waarmee-oproepen-spreken). Ze wordt gelezen met of zonder `GLOBAL_TWILIO_ACCOUNT_SID`, en zolang ze is ingesteld, toont **Stem voor oproepen** in het Admin Dashboard haar alleen-lezen |
| `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` | `twilio.letProjectsChooseCallVoice` | Optioneel: `true` of `false`, of elk project zijn eigen stem kiest, zoals in [Projecten die hun eigen stem kiezen](#projecten-die-hun-eigen-stem-kiezen). Ze wordt gelezen met of zonder `GLOBAL_TWILIO_ACCOUNT_SID`, en zolang ze is ingesteld, staat **Projecten de stem voor hun oproepen laten kiezen** in het Admin Dashboard vergrendeld |

Met Helm stelt u ze in onder `twilio` in uw values. Om het auth token buiten de values te houden die Helm bij elke release opslaat, zet u het in een eigen Secret en noemt u die Secret in `twilio.existingSecret.name`:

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

Zet telefoonnummers tussen aanhalingstekens in een values-bestand, en geef ze door met `--set-string` in plaats van `--set`: zonder aanhalingstekens is `+14155550100` een getal, dat de chart weigert. De chart weigert ook andere `twilio`-waarden zonder `twilio.accountSid` (alle behalve `twilio.callVoice` en `twilio.letProjectsChooseCallVoice`, die gelden wie het account ook instelt), een Account SID zonder auth token, een auth token dat zowel in `twilio.authToken` als in een Secret staat, een `twilio.callVoice` die geen van de stemmen is, en een `twilio.letProjectsChooseCallVoice` die niet `true` of `false` is. Met Terraform stelt u dezelfde waarden in op een `helm_release`, het auth token als gevoelige waarde.

Met Docker Compose stelt u de `GLOBAL_TWILIO_`-instellingen in `config.env` in en voert u daarna `npm run start` uit om de containers opnieuw te maken.

OneUptime leest de variabelen bij het opstarten. Is er een onjuist, zoals een telefoonnummer dat OneUptime niet kan lezen of een ontbrekend auth token, dan verstuurt het account geen sms en belt het niet totdat dat is opgelost; het log van de server, **Admin Dashboard > Instellingen > Oproep en sms** en de checklist op `/admin/setup` noemen de variabele. Een `GLOBAL_TWILIO_CALL_VOICE` die geen stem noemt die OneUptime aanbiedt, houdt geen oproep tegen: oproepen spreken met de standaardstem van het account totdat dat is opgelost, en dezelfde drie plekken noemen haar. Een `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` die `true` noch `false` is, laat geen enkel project zijn stem kiezen totdat dat is opgelost, en dezelfde drie plekken noemen ook die. Het auth token wordt nooit getoond. Wijzig de variabelen en herstart OneUptime om het account te wijzigen: het Admin Dashboard wijzigt het niet.

### Projectconfiguraties beheren met Terraform

Een projectconfiguratie is ook de resource `oneuptime_call_and_sms_config` van de [Terraform-provider](/docs/terraform/index), en een datasource met dezelfde naam leest er een. Het Auth Token is gevoelig, dus plannen, logs en uitvoer tonen het nooit. Geef het door in een gevoelige variabele:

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

- **Projectstandaard.** Terraform maakt een configuratie alleen met `is_project_default = true` de projectstandaard. Laat je het weg, dan stuurt Terraform `false`, dus de eerste configuratie van een project wordt niet de standaard zoals in het dashboard. Zet het op één configuratie per soort bericht: twee met dezelfde `used_for` die het allebei zetten, nemen elkaar bij elke apply de standaard af. OneUptime zet `is_project_default_for_sms` en `is_project_default_for_calls`, die Terraform alleen leest.
- **Telefoonnummers.** Schrijf elk nummer met `+` en de landcode. Spaties, streepjes, punten en haakjes tussen de cijfers zijn geen probleem: OneUptime slaat `+1 415 555 0100` op als `+14155550100`, en Terraform herkent daarin het nummer dat u schreef, dus een plan toont geen wijzigingen.
- **API-sleutel.** De sleutel die Terraform gebruikt, moet het Auth Token kunnen lezen: **Projecteigenaar**, **Projectbeheerder**, of **Read Call and SMS** in een aangepaste rol, naast het maken en bewerken van configuraties. Met een sleutel die dat niet kan, mislukt het lezen van de configuratie, en de fout zegt wie het token mag lezen.
- **Verwijzingen.** `call_sms_config_id` van een statuspagina en `project_call_sms_config_id` van een beleid voor inkomende gesprekken nemen de `id` van de configuratie.

### Aparte nummers voor oproepen en sms

Een Twilio-nummer kan bellen en sms versturen, of maar een van beide, en in sommige landen kan geen enkel nummer allebei: nationale nummers kunnen alleen voor spraak zijn, terwijl sms-berichten een mobiel nummer nodig hebben. Een configuratie, die van een project of die van de installatie, kan onder **Meer velden** nummers voor sms opgeven:

| Veld | Wat ervandaan uitgaat |
| --- | --- |
| **Twilio primair telefoonnummer** | Oproepen, en sms zolang er geen sms-nummers zijn opgegeven |
| **Twilio secundaire telefoonnummers** | Oproepen, en sms zolang er geen sms-nummers zijn opgegeven, naar ontvangers in het land van elk nummer |
| **Twilio sms-telefoonnummers** | Elke sms, zodra ze zijn opgegeven: vanaf het nummer in het land van de ontvanger, anders vanaf het eerste |

Als uw nummer alleen kan bellen, houd het dan als **Twilio primair telefoonnummer** en vul een nummer dat sms kan versturen, zoals een mobiel nummer, in bij **Twilio sms-telefoonnummers**. Zodra een configuratie sms-nummers opgeeft, gaat er geen sms meer uit van haar andere nummers; geef dus elk nummer op dat sms moet versturen.

Een configuratie zonder sms-nummers verstuurt sms, zoals voorheen, vanaf dezelfde nummers als oproepen. **Test-sms verzenden** en **Testoproep verzenden** gaan uit van het nummer waarvandaan een echte sms of oproep naar dezelfde ontvanger zou gaan. Als Twilio een sms weigert met fout 21606, kan het nummer geen sms versturen: voeg bij **Twilio sms-telefoonnummers** een nummer toe dat het wel kan.

> [!NOTE]
> Welke nummers sms kunnen versturen, en of een afzender eerst geregistreerd moet worden, verschilt per land: waar registratie verplicht is, kan een sms van een niet-geregistreerd nummer worden geblokkeerd of als spam worden gemarkeerd. Controleer [de sms-richtlijnen van Twilio](https://www.twilio.com/en-us/guidelines/sms) voor elk land waarnaar u verstuurt voordat u op een nummer vertrouwt.

### Een account alleen voor sms, of alleen voor oproepen

Een account dat u alleen voor sms gebruikt, of alleen voor oproepen, heeft geen nummer nodig voor het andere. Kies dat bij **Dit account gebruiken voor**, en het formulier vraagt alleen om de nummers die die keuze nodig heeft:

| Keuze | Nummers die nodig zijn | Wat het nooit verstuurt |
| --- | --- | --- |
| **Oproepen en sms** | **Twilio primair telefoonnummer** | Niets |
| **Alleen sms** | **Twilio sms-telefoonnummers** | Oproepen |
| **Alleen oproepen** | **Twilio primair telefoonnummer** | Sms |

Een project heeft een standaard voor sms en een standaard voor oproepen, en een configuratie is de standaard voor wat ze verstuurt. In het rijmenu van een configuratie maakt **Instellen als projectstandaard voor sms** of **Instellen als projectstandaard voor oproepen** haar de standaard voor wat ze verstuurt en laat de andere standaard zoals die is, zodat een configuratie op **Alleen sms** en een op **Alleen oproepen** allebei de standaard kunnen zijn. Een configuratie op **Oproepen en sms** neemt beide. De kolom **Projectstandaard** toont waarvoor elke configuratie de standaard is, en **Niet meer als projectstandaard gebruiken** in het rijmenu maakt daar een einde aan.

Wat geen standaard verstuurt, gaat zoals het zonder configuratie zou gaan: zolang de enige standaard op **Alleen sms** staat, lopen oproepen naar de leden van het project via de configuratie voor de hele installatie. Kan geen enkele configuratie een bericht versturen, dan staat in het logboek van het bericht dat de configuratie van het project daar niet voor wordt gebruikt, en wie dat kan wijzigen.

Statuspagina's bieden alleen de configuraties aan die sms versturen, en **Test-sms verzenden** en **Testoproep verzenden** verschijnen alleen voor wat een configuratie verstuurt. Elke bestaande configuratie staat, zoals voorheen, op **Oproepen en sms**. Via de API en Terraform is de keuze het veld `usedFor`, en een configuratie zonder de nummers die haar keuze nodig heeft, wordt geweigerd.

### De stem waarmee oproepen spreken

Oproepen spreken met de stem die uw Twilio-account standaard gebruikt: de gratis Basic-stem van Twilio, tenzij u in de Twilio Console een andere hebt gekozen. Volgens Twilio zijn de Basic-stemmen niet bedoeld voor productie, dus elk account kan in plaats daarvan met een van deze neurale stemmen spreken. Kies die van het account voor de hele installatie in de kaart **Stem voor oproepen** op **Admin Dashboard > Instellingen > Oproep en sms**, en die van een projectconfiguratie bij **Stem voor oproepen** onder **Meer velden**. Om die van het account voor de hele installatie vanuit code in te stellen, gebruikt u `GLOBAL_TWILIO_CALL_VOICE` (`twilio.callVoice` met Helm): zie [Het account voor de hele installatie instellen met omgevingsvariabelen](#het-account-voor-de-hele-installatie-instellen-met-omgevingsvariabelen).

| Stem | Gemaakt door | Klinkt als |
| --- | --- | --- |
| `Polly.Joanna-Neural` | Amazon Polly | Amerikaans-Engels, vrouwelijke stem |
| `Polly.Matthew-Neural` | Amazon Polly | Amerikaans-Engels, mannelijke stem |
| `Polly.Amy-Neural` | Amazon Polly | Brits-Engels, vrouwelijke stem |
| `Polly.Brian-Neural` | Amazon Polly | Brits-Engels, mannelijke stem |
| `Google.en-US-Neural2-F` | Google | Amerikaans-Engels, vrouwelijke stem |
| `Google.en-US-Neural2-J` | Google | Amerikaans-Engels, mannelijke stem |

Elke oproep via het account spreekt met die stem: on-call-meldingen en het antwoord op de toets die u indrukt, het bericht dat op de voicemail wordt ingesproken, verificatiecodes, **Testoproep verzenden** en de begroetingen van een beleid voor inkomende oproepen. Met deze stemmen wordt een nummer als `INC-42` met SSML gespeld, wat natuurlijker klinkt dan de losse letters die andere stemmen krijgen. Twilio rekent deze stemmen aan op het account dat de oproep plaatst: $0.0032 per 100 tekens in november 2026, minder dan 3 Amerikaanse cent per oproep voor een melding, in elke taal. Zie [de spraakprijzen van Twilio](https://www.twilio.com/en-us/voice/pricing/us). Laat **Stem voor oproepen** leeg om de standaardstem van het account te houden. Via de API en Terraform is de stem het veld `twilioCallVoice`, en een stem die niet in de tabel staat, wordt geweigerd.

#### Oproepen in andere talen

De oproep voor een on-call-melding aan iemand die OneUptime in een andere taal gebruikt, is in die taal wanneer het account met een van de stemmen hierboven spreekt: de woorden zijn in die taal geschreven, en een stem van die taal spreekt ze uit, een vrouwenstem als het account met een vrouwenstem spreekt en een mannenstem als het met een mannenstem spreekt. De vraag om een toets, de details die worden herhaald als er geen toets wordt ingedrukt, het antwoord op een verkeerde toets en de antwoorden op de toetsen zijn allemaal in die taal, en de toetsen blijven 1 en 2. Dit zijn de stemmen, uit de lijst met neurale stemmen van Twilio, gecontroleerd op 27 november 2026; ze kosten hetzelfde als de stemmen hierboven:

| Taal | Vrouwenstem | Mannenstem |
| --- | --- | --- |
| Duits | `Polly.Vicki-Neural` | `Polly.Daniel-Neural` |
| Frans | `Polly.Lea-Neural` | `Polly.Remi-Neural` |
| Spaans | `Polly.Lucia-Neural` | `Polly.Sergio-Neural` |
| Italiaans | `Polly.Bianca-Neural` | `Polly.Adriano-Neural` |
| Portugees | `Polly.Camila-Neural` | `Polly.Thiago-Neural` |
| Nederlands | `Polly.Laura-Neural` | `Google.nl-NL-Wavenet-G` |
| Deens | `Polly.Sofie-Neural` | `Google.da-DK-Wavenet-G` |
| Noors | `Polly.Ida-Neural` | `Google.nb-NO-Wavenet-G` |
| Zweeds | `Polly.Elin-Neural` | `Google.sv-SE-Wavenet-G` |
| Russisch | `Google.ru-RU-Wavenet-A` | `Google.ru-RU-Wavenet-B` |
| Japans | `Polly.Kazuha-Neural` | `Polly.Takumi-Neural` |
| Koreaans | `Polly.Seoyeon-Neural` | `Google.ko-KR-Neural2-C` |
| Vereenvoudigd Chinees | `Polly.Zhiyu-Neural` | `Google.cmn-CN-Wavenet-B` |
| Traditioneel Chinees | `Google.cmn-TW-Wavenet-A` | `Google.cmn-TW-Wavenet-B` |
| Hindi | `Polly.Kajal-Neural` | `Google.hi-IN-Neural2-B` |
| Arabisch | `Google.ar-XA-Wavenet-A` | `Google.ar-XA-Wavenet-B` |
| Perzisch | Geen: oproepen zijn in het Engels | Geen: oproepen zijn in het Engels |

Amazon Polly noch Google heeft een Perzische stem, dus een oproep aan iemand die OneUptime in het Perzisch gebruikt, is in het Engels, net als elke oproep via een account dat zijn standaardstem houdt, die alleen Engels spreekt. Het log van een oproep bewaart wat de oproep zei, in de taal waarin hij het zei. Ook de oproep die een telefoonnummer verifieert, is in de taal van de persoon van wie het nummer is: hij zegt zijn code cijfer voor cijfer, met een pauze tussen de cijfers, drie keer. Hetzelfde geldt voor **Testoproep verzenden** en de testoproep op **Admin Dashboard > Instellingen > Oproep en sms**, in de taal van de persoon die ze verstuurt. De begroetingen van een beleid voor inkomende oproepen worden uitgesproken in de taal waarin ze volgens het team zijn geschreven, door de stem van die taal van dezelfde soort als die van het account: zie [Berichten in uw taal](/docs/on-call/incoming-call-policy#berichten-in-uw-taal). Via uw eigen [Sms- en belgateway](/docs/self-hosted/sms-and-call-gateway) krijgt een oproep zijn woorden in het Engels en in de taal van de persoon, Perzisch inbegrepen, en kiest uw gateway de stem.

#### Projecten die hun eigen stem kiezen

Op een zelf gehoste installatie kan een hoofdbeheerder elk project de stem van zijn oproepen via het account voor de hele installatie laten kiezen: zet **Projecten de stem voor hun oproepen laten kiezen** aan in de kaart **Stemmen van projecten** op **Admin Dashboard > Instellingen > Oproep en sms**. Een **Projecteigenaar** of **Projectbeheerder** kiest die dan in de kaart **Stem voor oproepen** onder **Meer instellingen** op **Projectinstellingen > Meldingen > Meldingskanalen**, en een project dat er geen kiest, spreekt met de stem van de installatie. Twilio rekent de stem van elk project aan op het account voor de hele installatie, dus de schakelaar staat eerst uit, en wie hem uitzet, zet elk project terug op de stem van de installatie. OneUptime Cloud biedt dit niet: kies een stem met een eigen projectconfiguratie. Via de API is de stem het veld `callVoice` van het project, dat wordt geweigerd zolang de schakelaar uit staat. Om de schakelaar vanuit code in te stellen, zet u `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` (`twilio.letProjectsChooseCallVoice` met Helm) op `true` of `false`: zolang die is ingesteld, staat de schakelaar vergrendeld, met de naam van de variabele, en verandert hij alleen daar.

### Voicemail bij oproepen voor dienst

Voor Twilio is een oproep die de voicemail aanneemt, beantwoord, net als een oproep die een persoon aanneemt. Daarom vraagt elke oproep voor dienst Twilio op de achtergrond of een persoon of de voicemail opnam, met [antwoordapparaatdetectie](https://www.twilio.com/docs/voice/answering-machine-detection): wie opneemt, hoort de melding meteen. Een oproep die de voicemail aanneemt, telt als niet beantwoord, net als een oproep die onbeantwoord blijft, en de melding gaat verder zoals bij een gemiste oproep. Zodra de begroeting eindigt, spreekt OneUptime een kort bericht in met wat de oproep zei. Het log van de oproep zegt of er een bericht is ingesproken, en de feed van het incident ook: "Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3. It went to voicemail, and a message was left."

Twilio rekent antwoordapparaatdetectie aan voor elke beantwoorde oproep die het controleert, op het account dat de oproep plaatst: het account van de hele installatie of de eigen configuratie van het project. Het staat voor elk project aan. Zet **Voicemail bij oproepen voor dienst** uit onder **Meer instellingen** op **Projectinstellingen > Meldingen > Meldingskanalen** om het uit te zetten: een oproep die de voicemail aanneemt, telt dan weer als beantwoord, zoals voorheen. **Testoproep verzenden** en inkomende oproepen worden nooit gecontroleerd. Net als de afloop van oproepen heeft het nodig dat Twilio uw server kan bereiken: zie de volgende sectie.

## 3. Configureer netwerktoegang

Versturen werkt met alleen uitgaande toegang. Bezorgupdates, de afloop van oproepen, bevestigen met het toetsenblok en inkomende oproepen hebben nodig dat Twilio uw server kan bereiken.

```mermaid title="Uitgaand versturen, inkomende callbacks"
sequenceDiagram
    participant O as OneUptime
    participant T as Twilio
    participant P as Telefoon van<br/>de responder
    O->>T: Verstuurt een sms<br/>of start een oproep
    T->>P: Sms of spraakoproep
    T-->>O: Callback met de<br/>bezorgstatus van de sms
    P->>T: Drukt op 1 om<br/>te bevestigen
    T-->>O: Callback met<br/>de toetsinvoer
```

Een privé-installatie heeft DNS-resolutie en uitgaand HTTPS via TCP 443 naar Twilio nodig om sms en oproepen in te dienen. Twilio raadt aan uitgaand HTTPS naar `*.twilio.com` toe te staan, omdat de API-adressen dynamisch zijn; zie [Twilio-IP-adressen](https://help.twilio.com/articles/115015934048-All-About-Twilio-IP-Addresses). Pas dit toe op het uitgaande verkeer van de workload van de OneUptime-applicatie, inclusief Kubernetes-NetworkPolicies en externe firewalls.

Inkomende toegang hangt af van de functie:

| Functie | Moet Twilio OneUptime bereiken? |
| --- | --- |
| Sms indienen | Nee. Updates van de bezorgstatus hebben wel een callback nodig. |
| Een eenvoudige spraakoproep als test | Nee. OneUptime levert de gesproken instructies mee met het uitgaande API-verzoek. |
| Weten of een on-call-oproep is beantwoord | Ja. Twilio meldt hoe elke oproep eindigde, en of een persoon of de voicemail opnam, zodat de feed van het incident kan zeggen wanneer iemand niet opnam. Zonder dit gaan oproepen nog steeds uit. |
| Op 1 drukken om een on-call-waarschuwing te bevestigen | Ja. Twilio stuurt de toetsinvoer naar OneUptime. |
| Beleid voor inkomende oproepen | Ja. Twilio vraagt de oproepinstructies op en meldt de resultaten van het kiezen. |

Dit zijn de externe paden, via de Nginx-gateway van OneUptime. De placeholders verschillen per melding:

| Methode | Pad | Doel |
| --- | --- | --- |
| POST | `/notification/sms/status-callback/:smsLogId/:token` | Bezorgstatus van de sms |
| POST | `/notification/call/status-callback/:callLogId/:token` | Afloop van de oproep |
| POST | `/notification/call/amd-callback/:callLogId/:token` | Of een persoon of de voicemail een on-call-oproep aannam |
| POST | `/api/user-notification-log-timeline/call/gather-input/:itemId?token=...` | Bevestigen met het toetsenblok |
| POST | `/notification/incoming-call/voice` | Optionele instructies voor inkomende oproepen |
| POST | `/notification/incoming-call/dial-status/:callLogId/:callLogItemId` | Optionele resultaten van het routeren van inkomende oproepen |
| POST | `/notification/incoming-call/ended` | Optioneel einde van een inkomende oproep |

OneUptime maakt de URL's voor sms, de afloop van oproepen en bevestiging automatisch aan. Vervang hun tokens niet door een vaste webhook-URL. Volg voor inkomende oproepen [het beleid voor inkomende oproepen](/docs/on-call/incoming-call-policy), dat de webhook van het nummer configureert wanneer u een nummer koppelt.

Twilio vereist [openbaar bereikbare webhook-URL's](https://www.twilio.com/docs/usage/webhooks/webhooks-overview). Gebruik een openbaar vertrouwd TLS-certificaat en behoud via proxy's de oorspronkelijke host, het protocol, het pad, de queryparameters, de body en de header `X-Twilio-Signature`. Elke callback in de tabel controleert de handtekening van Twilio, gemaakt met het Auth Token van het Twilio-account dat de sms verstuurde of de oproep plaatste: de Twilio-configuratie van het project of het account voor de hele installatie. De callbacks voor sms-bezorging, de afloop van oproepen en voicemail controleren ook het token in hun URL, en bevestigen met het toetsenblok het ondertekende token in de query: de handtekening laat zien dat een verzoek van Twilio komt, en het token over welke sms of oproep het gaat. Een callback waarvan de handtekening niet klopt, wordt met een 403 geweigerd en verandert niets. Stel tokens niet bloot in gedeelde logs of schermafbeeldingen. Zie [Twilio-webhookbeveiliging](https://www.twilio.com/docs/usage/webhooks/webhooks-security).

> [!IMPORTANT]
> Twilio ondertekent precies de URL die het aanroept en elke parameter die het verstuurt, dus OneUptime weigert een callback die een proxy onderweg heeft gewijzigd, en dan worden de bezorgstatussen van sms'en, de afloop van oproepen en bevestigingen met het toetsenblok niet meer bijgewerkt. Controleer dat elke proxy tussen Twilio en OneUptime het pad, de querystring, de body en de header `X-Twilio-Signature` ongewijzigd en zonder omleiding doorgeeft. OneUptime controleert de handtekening tegen de URL die `HOST` en `HTTP_PROTOCOL` opleveren, en tegen de URL die de headers `Host`, `X-Forwarded-Host` en `X-Forwarded-Proto` van het verzoek noemen, dus het is genoeg als een van beide de openbare URL is die Twilio aanriep. Weigert OneUptime een callback, dan staat in het log van de server een regel waarvan het bericht begint met `Twilio callback refused` en die de reden noemt, zonder de tokens of het Auth Token, op elk logniveau, tenzij logging uit staat. Elk soort callback krijgt hoogstens één zo'n regel per minuut, met hoeveel callbacks van dat soort er zijn geweigerd, zodat een proxy die elke callback breekt het log niet overspoelt.

OneUptime-gezondheid in het Admin Dashboard zegt wanneer de callbacks van Twilio worden geweigerd of niet aankomen, en de doctor ook. "Twilio-callbacks geweigerd" is één bevinding voor elk soort callback dat OneUptime de afgelopen dag heeft geweigerd: toetsaanslagen, oproepstatussen, antwoordapparaatmeldingen of bezorgstatussen van sms'en. De bevinding zegt hoeveel er zijn geweigerd, wanneer de laatste was en waarom, zonder de tokens of het Auth Token, en verdwijnt een dag na de laatste weigering: een callback van dat soort die sindsdien is aangenomen, laat haar niet verdwijnen, omdat de callbacks van het ene project nog geweigerd kunnen worden terwijl die van andere wel doorkomen. "Twilio-callbacks bereiken deze server niet" zegt dat 10 of meer sms'en en oproepen die de afgelopen dag via Twilio zijn verstuurd, meer dan 30 minuten op hun status hebben gewacht, en dat er geen callback is aangekomen nadat de nieuwste ervan werd verstuurd: de sms'en blijven op Bezig met verzenden staan en de oproepen op Bezig met bellen. Die bevinding verdwijnt zodra er weer callbacks aankomen. Beide zijn een waarschuwing, en iets om op te lossen zolang oproepen voor dienst via Twilio gaan, omdat op 1 drukken om te bevestigen dan niet werkt. Een geweigerde toetsaanslag is altijd iets om op te lossen: het was een responder die bevestigde. Geweigerde callbacks wijzen op een proxy die ze wijzigt, of op een host, protocol of Auth Token dat is veranderd tussen een verzending en de callbacks ervan, zoals de opmerking hierboven zegt. Callbacks die nooit aankomen, wijzen op een server die Twilio niet kan bereiken: publiceer hem zoals de volgende sectie laat zien. Het ondersteuningspakket bevat de aantallen, voor elk soort callback, en hoeveel sms'en en oproepen nog wachten.

### Callbacks publiceren vanuit een privé-installatie

:::steps
1. Publiceer DNS voor uw OneUptime-hostnaam, bijvoorbeeld `oneuptime.example.com`, wijzend naar een vanaf internet bereikbare reverse proxy of load balancer. Sta inkomend TCP 443 toe en configureer een openbaar vertrouwd certificaat met de volledige keten. Een privé-IP, alleen intern DNS of de VPN-verbinding van een beheerder geven Twilio geen verbinding.
2. Geef die gateway een netwerkroute naar de privé-ingress van OneUptime, rechtstreeks of via uw eigen site-to-site-VPN of private link. Sta de upstream-poort van de dienst toe. Een Kubernetes-dienst van het type `ClusterIP` heeft een bereikbare ingress of een andere route vanaf de gateway nodig. Houd databases en andere interne diensten privé.
3. Publiceer alleen de callbackpaden uit de tabel hierboven die u gebruikt. Stuur ze door via de Nginx-gateway van OneUptime, die het externe voorvoegsel `/notification` op de applicatie afbeeldt. Behoud `/api` op de route voor bevestigen met het toetsenblok. Behoud de HTTP-methode en de verzoekgegevens; stuur niet door naar een andere URL. Behoud de openbare `Host` en stel op uw proxy vertrouwde forwarding-headers in voor de openbare host en het HTTPS-schema.
4. Zonder deze routes uit van browser-SSO, CAPTCHA en aanmeldpagina's van de proxy. Laat de callback-authenticatie van OneUptime aanstaan. Beperk de toegang tot de privé-oorsprong tot de gateway en geautoriseerde interne clients.
5. Stel `HOST=oneuptime.example.com` en `HTTP_PROTOCOL=https` in de `config.env` van Docker Compose in, of `host: oneuptime.example.com` en `httpProtocol: https` in de Helm-values. Pas de wijziging van de installatie toe en wacht tot de applicatie opnieuw is gestart. Deze instellingen maken URL's aan; ze maken geen DNS, certificaten of firewallregels aan. OneUptime heeft geen aparte instelling voor een hostnaam voor Twilio-callbacks. Verandert de hostnaam, werk dan ook de webhook van bestaande Twilio-telefoonnummers bij.
:::

Het dashboard kan op een privé-ingress blijven: met split DNS lossen medewerkers dezelfde hostnaam via het bedrijfsnetwerk of de VPN op naar die ingress, terwijl Twilio hem oplost naar de gateway. Bied op beide wegen een certificaat aan dat geldig is voor die hostnaam. De [instellingen voor toegang tot privénetwerken](/docs/self-hosted/private-network-access) van OneUptime regelen uitgaande verzoeken naar interne diensten; `ALLOW_PRIVATE_NETWORK_WEBHOOKS` publiceert geen inkomend endpoint.

### IP-beperkingen en installaties zonder inkomende toegang

De gewone bronadressen van de webhooks van Twilio veranderen, dus gebruik geen SIP- of media-IP-bereiken als allowlist voor callbacks. In aanmerking komende Twilio-edities bieden [Static Proxy for Webhooks](https://www.twilio.com/docs/iam/twilio-editions/twilio-static-proxy). Controleer of uw editie in aanmerking komt en welke producten worden ondersteund, en configureer uw firewall met de bereiken die Twilio nu publiceert; blijf de callbacks valideren, ook als u het gebruikt.

> [!WARNING]
> Als beleid inkomende verbindingen verbiedt, kunnen sms indienen en eenvoudig ingebouwd spraak afspelen werken met uitgaand HTTPS. Updates van sms-bezorging, de afloop van oproepen, bevestigen met het toetsenblok en het routeren van inkomende oproepen werken niet zonder bereikbare callbacks. Een volledig afgesloten installatie kan Twilio niet gebruiken.

Voor ontwikkeling beschrijft de [handleiding voor het testen van webhooks](https://www.twilio.com/docs/usage/webhooks/webhook-testing) van Twilio het gebruik van een openbare tunnel: stuur die door naar een proxy die alleen de nodige routes toestaat, configureer de resulterende hostnaam zoals hierboven en stop de tunnel na het testen. Ook een tunnel opent inkomende toegang.

## 4. Test aflevering en callbacks afzonderlijk

:::steps
1. Controleer van buiten uw bedrijfsnetwerk en VPN dat de callback-hostnaam naar de openbare gateway oplost en een geldig TLS-certificaat aanbiedt. Een GET vanuit de browser test deze POST-callbacks niet.
2. Gebruik **Test-sms verzenden** en **Testoproep verzenden** op de Twilio-configuratie van het project. Bevestig de ontvangst op de bestemmingstelefoon. Beide vereisen toestemming om Twilio-configuraties toe te voegen: **Projecteigenaar**, **Projectbeheerder**, of **Create Call and SMS** en **Read Call and SMS** in een aangepaste rol. Eén persoon kan 20 tests per uur versturen, testoproepen van een beleid inbegrepen.
3. Stel voor de gebruiker een geverifieerd sms- of oproepcontact en meldingsregels in en activeer daarna een gecontroleerde on-call-melding. Druk op 1 en controleer de bevestiging in OneUptime. Gebruikt u beleid voor inkomende oproepen, bel dan het geconfigureerde nummer en controleer de routering en het oproeplogboek.
4. Controleer de bezorgstatus van de sms in OneUptime, onder [Meldingslogboeken](/docs/notifications/notification-logs), en in de berichtlogboeken van Twilio. Een geaccepteerde verzending bewijst geen bezorging; [Twilio meldt latere statuswijzigingen via callbacks](https://www.twilio.com/docs/messaging/guides/track-outbound-message-status).
:::

Voor het account voor de hele installatie wacht de test-sms op de pagina Serverinstelling van het Admin Dashboard tot 20 seconden tot Twilio zegt hoe de sms is afgelopen. De test zegt dat de sms is afgeleverd, of dat dat niet is gelukt en waarom: bijvoorbeeld Twilio-fout 30034 wanneer het afzendernummer niet is geregistreerd voor A2P 10DLC, wat providers in de VS vereisen. Zegt Twilio in die tijd niets, dan zegt de test dat Twilio de sms heeft aangenomen, zoals voorheen.

Het Admin Dashboard volgt ook wat de callbacks van Twilio zeggen over de sms'en en oproepen van het account voor de hele installatie nadat Twilio ze heeft aangenomen. Het zegt dat sms mislukt wanneer er binnen een uur vijf onafgeleverd eindigen om een reden van het afzendernummer of het account, zoals 30034, of wanneer ze zonder duidelijke reden onafgeleverd eindigen bij drie of meer nummers. De reden geeft de foutcode van Twilio en wat die betekent: registreer bij 30034 het afzendernummer voor A2P 10DLC in de Twilio-console. Eén telefoon die uit staat of geen sms kan ontvangen, telt niet mee. Sms geldt weer als werkend zodra een sms van dat nummer is afgeleverd: sms'en die Twilio blijft aannemen, maken daar geen einde aan. Weigerden de providers op de bestemming ze, zoals bij 30034, dan moet de afgeleverde sms naar een nummer met dezelfde landcode gaan, zoals +1 voor de VS en Canada: een sms die in een ander land is afgeleverd, maakt er geen einde aan. Sms'en en oproepen via de eigen Twilio-configuratie van een project veranderen nooit wat het Admin Dashboard zegt. Eén keer per dag, en binnen vijf minuten nadat de instellingen zijn opgeslagen, leest OneUptime ook het account voor de hele installatie uit bij Twilio, zonder iets te versturen. Weigert Twilio de Account SID en het Auth Token ervan (Twilio-fout 20003), of zegt Twilio dat het account is opgeschort of gesloten, dan gelden sms en oproepen als mislukt, in de woorden van Twilio, totdat een latere controle of sms lukt, en zegt de pagina Serverinstelling wanneer de inloggegevens voor het laatst zijn gecontroleerd.

| Symptoom | Waar u kijkt |
| --- | --- |
| Er wordt niets verzonden | Inloggegevens, de mogelijkheden van het nummer, beperkingen van het account en de uitgaande verbinding. |
| Twilio weigert sms met fout 21606 | Het nummer kan geen sms versturen. Voeg bij **Twilio sms-telefoonnummers** een nummer toe dat het wel kan: zie [Aparte nummers voor oproepen en sms](#aparte-nummers-voor-oproepen-en-sms). |
| Oproepen of sms gaan via een ander account dan dat van het project | Geen configuratie is de projectstandaard ervoor: de kolom **Projectstandaard** toont waarvoor elke configuratie de standaard is. Zie [Een account alleen voor sms, of alleen voor oproepen](#een-account-alleen-voor-sms-of-alleen-voor-oproepen). |
| De sms of oproep komt aan, maar de status of de bevestiging wordt niet bijgewerkt | De callback-URL en de logs van de openbare ingress. De [uitleg van Twilio over HTTP-ophaalfouten](https://www.twilio.com/docs/api/errors/11200) helpt bij onbereikbare callbacks, TLS-problemen en HTTP-fouten. Een 403 betekent dat OneUptime de callback heeft geweigerd: het log van de server noemt de reden, in een regel waarvan het bericht begint met `Twilio callback refused`, hoogstens één keer per minuut voor elk soort callback. OneUptime-gezondheid in het Admin Dashboard zegt wanneer callbacks worden geweigerd of niet aankomen. |

Een geslaagde testoproep alleen bewijst niet dat callbacks bereikbaar zijn.

### Wanneer de configuratie van een project niet meer verstuurt

Sms'en en oproepen aan de leden van een project gaan via de standaardconfiguratie van het project en vallen nooit terug op het account voor de hele installatie, dus een configuratie waarvan het Twilio-account ze weigert, bijvoorbeeld nadat het **Auth Token** ervan is vervangen of het account is opgeschort, houdt ze tegen. OneUptime houdt bij hoe de berichten via elke projectconfiguratie zijn verlopen, en zegt wanneer een configuratie niet meer werkt:

- De kolom **Status** van de tabel **Twilio-configuratie** zegt **Mislukt**, sinds wanneer, en wat is gestopt: sms, oproepen of allebei. Bij een Twilio-fout die OneUptime kent, zegt de kolom wat de fout betekent en wat u moet doen, en staan de eigen woorden en de foutcode van Twilio onder **Details**. Alleen een **Projecteigenaar**, een **Projectbeheerder**, of iemand met **Read Call and SMS** in een aangepaste rol ziet de kolom.
- **Inrichtingsstatus** noemt de configuratie onder **Oproepen komen niet aan**, en **Twilio-configuratie openen** opent de tabel ervan.
- De Projecteigenaren krijgen één e-mail telkens wanneer de configuratie begint te mislukken.
- De panelen die zeggen of meldingen de leden van het project per sms of oproep kunnen bereiken, zoals de begeleide inrichting voor on-call, zeggen dat dat niet kan, ook op OneUptime Cloud.

Een weigering van één ontvanger, zoals een nummer dat niet bestaat (Twilio-fout 21211), zegt niets over de configuratie en laat die zoals ze is. Vraagt Twilio om het rustiger aan te doen, is er een fout aan de kant van Twilio, of antwoordt Twilio helemaal niet, dan geldt de configuratie pas als mislukt wanneer dat 15 minuten heeft geduurd. De volgende sms of oproep die erlangs uitgaat, een test inbegrepen, wist dit allemaal, en dat doet ook het opslaan van het account, het Auth Token, de nummers of waarvoor ze wordt gebruikt.

## 5. Telefoonnummers van teamleden verifiëren

Een telefoonnummer toevoegen voor sms of oproepen verstuurt meteen de verificatiecode, en het verificatievenster opent. Het laat zien wanneer de code is verstuurd en tot wanneer hij geldig is, en verstuurt op verzoek een nieuwe code, hooguit één keer per minuut. Vóór het verifiëren hoeft niets opnieuw te worden verstuurd.

Als er geen code kan worden verstuurd, zegt het venster waarom, in plaats van te beweren dat er een is verstuurd: bijvoorbeeld dat er geen Twilio-account is ingesteld, zolang er geen standaardconfiguratie van het project en geen configuratie voor de hele installatie hierboven bestaat. Een nummer waarvan de eerste code niet kan worden verstuurd, wordt niet toegevoegd, en het formulier toont de reden, zoals dat Twilio een bestemmingsland weigert.

Een nummer dat voor sms is geverifieerd, is ook voor oproepen geverifieerd, zonder tweede code. Verifiëren via een oproep verifieert sms niet, omdat een nummer dat oproepen aanneemt, zoals een vaste lijn, niet altijd sms'jes kan ontvangen. Als Twilio een code accepteert die nooit aankomt, toont het sms-logboek van het project de bezorgstatus.

De sms met de code is in de taal waarin de persoon OneUptime gebruikt, net als de oproep, met de code aan het eind als gewone cijfers. Hij past in elke taal in één sms: een sms in Latijnse letters gaat uit in het GSM-7-alfabet, dus een paar accenten, zoals de ó van het Spaans, vallen weg, en een sms in een ander schrift, zoals Russisch of Japans, in Unicode.

Een hoofdbeheerder kan een nummer voor sms of oproepen dat een **Projecteigenaar** of **Projectbeheerder** voor een teamgenoot heeft toegevoegd, al laten oproepen voordat de eigenaar het verifieert: zet **Oproepen naar door beheerders toegevoegde telefoonnummers vóór verificatie toestaan** aan in de kaart **Verificatie van door beheerder toegevoegde telefoonnummers** onder **Meer instellingen** op **Admin Dashboard > Instellingen > Oproep en sms**. Er wordt dan geen code gestuurd wanneer zo'n nummer wordt toegevoegd, en het kan zonder wachten op een stap van Hoe ik bereikbaar ben van die persoon staan, gemarkeerd als niet geverifieerd tot die persoon het verifieert: zie [Regels van een teamgenoot](/docs/notifications/on-call-rules#regels-van-een-teamgenoot). De schakelaar staat eerst uit, en zolang hij uit staat, wordt een nummer pas opgeroepen als de eigenaar het heeft geverifieerd. OneUptime Cloud biedt dit niet.

## Volgende stappen

:::cards
- [Beleid voor inkomende oproepen](/docs/on-call/incoming-call-policy): Bellers via een Twilio-nummer uw on-call-engineers laten bereiken.
- [Escalatieregels](/docs/on-call/escalation-rules): Bepalen wie op elk niveau wordt opgeroepen, per sms, oproep of een andere methode.
- [Sms- en belgateway](/docs/self-hosted/sms-and-call-gateway): Sms-berichten en oproepen via uw eigen provider versturen in plaats van via Twilio.
- [SMTP](/docs/emails/smtp): Ook e-mail via uw eigen mailserver versturen.
- [Toegang tot privénetwerken](/docs/self-hosted/private-network-access): Workflows en webhooks interne tools laten bereiken.
- [Metrics voor de bezorging van meldingen](/docs/self-hosted/notification-delivery-metrics): Meten hoeveel sms-berichten en oproepen Twilio en de telefoon bereiken.
:::
