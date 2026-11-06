# Push-notifikationer

OneUptime alarmerer folk på telefonen via mobilappen **OneUptime On-Call** og i browseren via Web Push. Mobile pushes kører gennem **Expo Push**: En selvhostet instans sender dem som standard gennem OneUptimes push-relay, så den har brug for udgående netværksadgang til relayet og ingen egne loginoplysninger til Expo, Apple eller Google.

:::cards
- [Vælg, hvordan pushes sendes](#selvhostet-opsætning): Push-relayet eller dit eget Expo-adgangstoken.
- [Åbn firewallen](#netværksadgang): De adresser, din server og dine folks enheder når frem til.
- [Ring igennem lydløs tilstand](#kritiske-vagtalarmer-tilsidesætter-lydløs-tilstand): Lad vagtalarmer lyde på en telefon, der er sat på lydløs.
- [Ret pushes, der aldrig kommer frem](#fejlfinding): Hvad hver af Expos fejl betyder.
- [Slå push fra](#deaktivering-af-push-for-hele-serveren): Send intet gennem Expo, relayet eller browsere.
- [Nå telefoner uden Google](#air-gapped-push-med-unifiedpush): Gennem en push-app som ntfy, på dit eget netværk.
:::

## Sådan fungerer det

```mermaid title="Sådan når et push frem til en telefon eller en browser"
flowchart TB
    Server["Din OneUptime-<br/>server"]
    Relay["OneUptimes<br/>push-relay"]
    Expo["Expo Push"]
    APNs["Apple APNs"]
    FCM["Google FCM"]
    Phone["Appen OneUptime<br/>On-Call"]
    PushService["Browserens<br/>push-tjeneste"]
    Browser["Browser"]
    Server -->|"intet EXPO_ACCESS_TOKEN"| Relay
    Server -->|"EXPO_ACCESS_TOKEN sat"| Expo
    Relay --> Expo
    Expo --> APNs
    Expo --> FCM
    APNs --> Phone
    FCM --> Phone
    Server -->|"Web Push<br/>(VAPID)"| PushService
    PushService --> Browser
```

OneUptimes mobilapp registrerer et Expo Push-token hos backenden. Backenden sender notifikationer gennem OneUptimes push-relay eller direkte til Expo, når `EXPO_ACCESS_TOKEN` er konfigureret. Expo sender beskederne videre til Apple APNs eller Google FCM til levering på enheden.

Web Push-notifikationer bruger fortsat VAPID-nøgler og Web Push-protokollen.

## Selvhostet opsætning

Med den officielle mobilapp og standardrelayet behøver serveren ingen Expo-loginoplysninger. Til direkte levering via Expo skal du konfigurere `EXPO_ACCESS_TOKEN` med loginoplysninger, der passer til din apps Expo-projekt. Web Push kræver et VAPID-nøglepar, og OneUptime laver sit eget.

| Variabel | Helm-værdi | Standard | Hvad den gør |
| --- | --- | --- | --- |
| `PUSH_NOTIFICATION_RELAY_URL` | `pushNotification.relayUrl` | `https://oneuptime.com/api/notification/push-relay/send` | Hvor mobile pushes sendes hen, så længe `EXPO_ACCESS_TOKEN` ikke er sat. |
| `EXPO_ACCESS_TOKEN` | `expo.accessToken` | Tom | Sender mobile pushes direkte til Expo med dit Expo-projekts token. |
| `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED` | `pushNotification.relayServerEnabled` | Tom | Videresender mobile pushes for andre OneUptime-servere med denne servers `EXPO_ACCESS_TOKEN`. Tom betyder slået fra, medmindre `BILLING_ENABLED` er `true`. |
| `VAPID_PUBLIC_KEY` | `vapid.publicKey` | Tom | Den offentlige halvdel af nøgleparret, som browsere abonnerer med. |
| `VAPID_PRIVATE_KEY` | `vapid.privateKey` | Tom | Den private halvdel, der signerer hvert Web Push. |
| `VAPID_SUBJECT` | `vapid.subject` | Tom | En kontaktadresse, som browsernes push-tjenester kan nå dig på: en `https://`-adresse eller `mailto:` og en e-mailadresse. Tom betyder `https://` og din `HOST`. |

Så længe begge nøgler er tomme, laver OneUptime selv nøgleparret: `npm start` skriver et i `config.env`, og alle andre steder, som på Kubernetes, laver OneUptime et ved sin første start og gemmer det i sin database med den private nøgle krypteret. Vil du bruge dit eget nøglepar, så sæt begge nøgler. Behold nøgleparret: Browsere, der abonnerede med ét nøglepar, holder op med at modtage pushes, når det ændres.

:::tabs
@tab Docker Compose
```bash title="config.env"
VAPID_PUBLIC_KEY=your-public-key
VAPID_PRIVATE_KEY=your-private-key
VAPID_SUBJECT=mailto:oncall@example.com
# Leave unset to send mobile pushes through the push relay.
EXPO_ACCESS_TOKEN=
```
@tab Kubernetes
```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  privateKey: your-private-key
  subject: mailto:oncall@example.com
# Leave empty to send mobile pushes through the push relay.
expo:
  accessToken:
```

:::details Opbevar den private nøgle i en Secret
`vapid.privateKey` holder den private nøgle i releasens værdier, som Helm gemmer med hver revision. For at holde den ude af dem skal du lægge den i en Kubernetes-Secret i OneUptimes namespace, under `privateKey`, og i stedet angive den Secret:

```bash
kubectl create secret generic oneuptime-vapid \
  --namespace oneuptime \
  --from-literal=privateKey=your-private-key
```

```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  existingSecret:
    name: oneuptime-vapid
  subject: mailto:oncall@example.com
```

Sæt `vapid.privateKey` eller `vapid.existingSecret.name`, ikke begge: chartet afviser de to sammen. Hvis din Secret har den private nøgle under en anden nøgle, angiver du den nøgle i `vapid.existingSecret.privateKeyKey`. Den offentlige nøgle bliver i `vapid.publicKey`: hver browser får den.
:::
:::

## Netværksadgang

| Retning | Destination | Protokol / port | Hvornår det kræves |
| --- | --- | --- | --- |
| OneUptime → standard-push-relay | `https://oneuptime.com/api/notification/push-relay/send`, `https://oneuptime.com/api/notification/push-relay/receipts` | HTTPS / TCP 443 | Mobilt push, når `EXPO_ACCESS_TOKEN` ikke er sat. |
| OneUptime → Expo | `https://exp.host/--/api/v2/push/send`, `https://exp.host/--/api/v2/push/getReceipts` | HTTPS / TCP 443 | Direkte mobilt push, når `EXPO_ACCESS_TOKEN` er sat. |
| OneUptime → browserens push-tjeneste | Det HTTPS-endpoint, der er gemt i browserens push-abonnement | HTTPS / normalt TCP 443 | Web Push. |
| Mobilapp eller browser → OneUptime | Dit OneUptime-værtsnavn | HTTPS / TCP 443 | Logge ind, registrere enheden og åbne notifikationslinks. |
| OneUptime og telefonerne → din push-server til UnifiedPush | Adressen på den push-server, du driver | HTTPS eller HTTP / push-serverens port | Push til Android-telefoner gennem UnifiedPush. |

Hvis du ændrer `PUSH_NOTIFICATION_RELAY_URL`, så tillad dens destinationsværtsnavn og den konfigurerede port. Et eget relay skal implementere OneUptimes relay-API. Disse standarder og skiftet mellem relay og direkte levering er defineret i [OneUptimes konfiguration](https://github.com/OneUptime/oneuptime/blob/main/config.example.env) og [push-tjenesten](https://github.com/OneUptime/oneuptime/blob/main/rust/crates/ou-notifications/src/push_support.rs). Direkte Expo-forespørgsler bruger det endpoint, der er dokumenteret i [Expos vejledning om afsendelse](https://docs.expo.dev/push-notifications/sending-notifications/). OneUptime læser leveringskvitteringer fra relayet på den samme adresse med `/receipts` i stedet for `/send`. Et relay uden den rute leverer stadig pushes; en enhed, hvis app er fjernet, opdages så først, når et senere push til den bliver afvist.

En selvhostet OneUptime-server videresender kun pushes for andre servere med `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED=true` og sit eget `EXPO_ACCESS_TOKEN`; uden indstillingen svarer den 404 på den adresse. Slå den kun til på den server, som dine andre OneUptime-servere sender gennem, og lad kun de servere nå den adresse.

Til Web Push skal du tillade de faktiske værter for abonnements-endpoints for de browsere, dit team bruger. OneUptime accepterer `fcm.googleapis.com`, `android.googleapis.com`, `jmt17.google.com`, `push.services.mozilla.com`, `notify.windows.com` og `push.apple.com`, inklusive deres underdomæner. Typiske eksempler er `updates.push.services.mozilla.com` og `web.push.apple.com`. [Browserens push-abonnement](https://developer.mozilla.org/en-US/docs/Web/API/PushSubscription) leverer destinationen; at tillade kun Expo eller OneUptimes relay muliggør ikke Web Push.

Tillad DNS-opslag og udgående TLS fra den OneUptime-proces, der sender notifikationer. Dens trust store skal kunne validere destinationens certifikat, og proxyer skal lade API-forespørgsler passere uden interaktiv godkendelse. Push-udbydere kalder ikke en webhook på din OneUptime-server, så serveren kan forblive privat, når brugernes enheder kan nå den via en VPN eller en anden privat forbindelse. En server uden adgang til sit relay eller eksterne push-tjenester kan ikke levere disse notifikationer.

Enhedernes forbindelse er et særskilt krav. iOS-enheder har brug for adgang til APNs, typisk TCP 5223 med TCP 443 som reserve; se [Apples aktuelle netværkskrav](https://support.apple.com/en-us/102266) for destinationsområder. Android-enheder har brug for adgang til FCM på TCP 5228–5230 og 443; brug [Googles aktuelle vejledning om værter og firewalls](https://firebase.google.com/docs/cloud-messaging/network-configuration). Disse enhedsporte skal ikke åbnes indgående på OneUptime, og serverens mobile flow bruger relayet eller Expo i stedet for at forbinde direkte til APNs/FCM.

:::steps
1. Tjek DNS og HTTPS fra den container eller pod, der sender notifikationer, til destinationen for din leveringsmåde: relayet, Expo eller en browsers push-tjeneste.
2. Send en test fra **Brugerindstillinger > Notifikationsmetoder > Push-notifikationer** med **Testnotifikation**, og bekræft, at den når frem til en registreret enhed. Test hver browser for sig til Web Push.
3. Tjek fejl fra relayet, Expo eller Web Push i OneUptimes logs; en vellykket indsendelse til API'et bekræfter ikke i sig selv levering på enheden.
:::

For mobile pushes læser OneUptime også Expos leveringskvittering omkring 15 minutter efter hvert push: Et push, der aldrig nåede enheden, vises så som ikke leveret i push-loggen og, for en vagtalarm, på vagttidslinjen.

## Afsendelse af et test-push

En masteradministrator kan tjekke push fra serverens side: **Send test-push** under **Admin Dashboard > Indstillinger > Push-notifikationer** sender et test-push til de telefoner og browsere, vedkommende har registreret, og til ingen andre. Når intet kan sendes, siger den hvorfor: Push er slået fra, intet er registreret, eller serveren har ingen VAPID-nøgler til en browser.

## Deaktivering af push for hele serveren

Hvis intet må forlade dit netværk via Expo, push-relayet eller en browsers push-tjeneste, kan en masteradministrator slå push fra under **Admin Dashboard > Indstillinger > Push-notifikationer**: Slå **Send push notifications** fra, og bekræft.

Mens push er slået fra:

- Intet pushes til telefoner eller browsere, i noget projekt. Det gælder også telefoner, der får deres alarmer gennem [UnifiedPush](#air-gapped-push-med-unifiedpush).
- Ingen enhed kan registreres. Fanen **Push-notifikationer** under **Brugerindstillinger > Notifikationsmetoder** viser hver person, at push er slået fra, og »Sådan når man mig« tilbyder ingen push-enheder.
- En alarm via en push-regel sendes ikke. Personens vagtlog siger `Push notification not sent: Push notifications are turned off on this server.`
- Parathed tæller push-enheder som ubrugelige, og reserven springer dem over. En person, hvis eneste bekræftede metode er en push-enhed, vises som utilgængelig.

For fortsat at nå folk på deres telefoner kan du tilføje en [brugerdefineret kanal](/docs/self-hosted/custom-notification-channels) til din egen app eller gateway. Hver OneUptime-server læser kontakten igen inden for 10 sekunder efter en ændring. Når push slås til igen, registreres enhederne igen fra mobilappen, næste gang den starter, eller fra browseren. Enterprise Editions brugerdefinerede kanaler understøtter både HTTP-webhooks og direkte [MQTT-brokere](/docs/self-hosted/custom-notification-channels#mqtt-broker-som-transport), så pushes kan nå mobile enheder uden internetadgang.

## Kritiske vagtalarmer (tilsidesætter lydløs tilstand)

Som standard adlyder en push-notifikation telefonen: En telefon på lydløs forbliver lydløs, og Forstyr ikke holder notifikationen tilbage. For den, der har vagt, er det den forkerte standard kl. 3 om natten, så mobilappen tilbyder en indstilling pr. enhed – **Settings > Notifications > Critical On-Call Alerts** – der lader *kun vagtalarmer* afspille en lyd gennem begge.

Omfanget er bevidst snævert. Kun alarmer, som en vagtnotifikationsregel frembringer, er omfattet. Ejerabonnementer, beskeder om nye noter, opdateringer om tilstandsskift og monitornotifikationer eskaleres aldrig, uanset hvad indstillingen siger.

```mermaid title="Hvornår en vagtalarm ringer igennem lydløs tilstand"
flowchart TB
    Page["En vagtalarm"]
    Rule{"Står dens vagtregel<br/>på ”Kritisk advarsel”?"}
    Device{"Critical On-Call Alerts<br/>slået til for denne enhed?"}
    OS{"Tillader telefonens system<br/>kritiske alarmer?"}
    Loud["Afspiller en lyd trods<br/>lydløs og Forstyr ikke"]
    Quiet["Leveres lydløst,<br/>som ethvert andet push"]
    Page --> Rule
    Rule -->|"ja"| Device
    Rule -->|"nej"| Quiet
    Device -->|"ja"| OS
    Device -->|"nej"| Quiet
    OS -->|"ja"| Loud
    OS -->|"nej"| Quiet
```

Fire ting skal alle være opfyldt, før en alarm tilsidesætter lydløs tilstand. Mangler blot én, leveres alarmen stadig – bare lydløst.

1. **Personen har slået det til for den enhed.** Gemt pr. enhed, slået fra som standard, i `UserPush.isCriticalAlertEnabled`. En persons telefon og tablet er separate valg. Versioner af appen nyere end 1.6.0 rapporterer det igen, hver gang de åbnes, som slået fra, mens telefonens egne indstillinger ikke tillader kritiske advarsler, så enhedslisten viser, hvad telefonen faktisk vil gøre.
2. **Den vagtregel, der sendte alarmen, beder om det.** Under **Brugerindstillinger > Sådan når man mig** står hver regel, der giver besked til en telefon, på ”Kritisk advarsel”, som er standard, eller på ”Normal”, der følger telefonens lydindstillinger – så en person kan blive vækket af en kritisk hændelse og få besked lydløst om en mindre. Gemt pr. regel i `UserNotificationRule.pushNotificationLevel`.
3. **Serveren markerer alarmen som kritisk.** Den sender APNs' kritiske lyd-payload plus `interruptionLevel: critical` til iOS og bruger en kritisk notifikationskanal til Android: `oncall_critical` eller den valgte alarms egen kanal (se [Valg af alarmlyd](#valg-af-alarmlyd)).
4. **Operativsystemet tillader det**, og det er her, de to platforme adskiller sig.

:::tabs
@tab iOS
Kritiske advarsler på iOS kræver entitlementet `com.apple.developer.usernotifications.critical-alerts`, som Apple efter ansøgning tildeler pr. udviklerkonto til apps, der underretter folk om akutte hændelser. Ansøg om det via [Apples ansøgningsformular til Critical Alerts](https://developer.apple.com/contact/request/notifications-critical-alerts-entitlement/).

Den officielle app **OneUptime On-Call** i App Store har entitlementet fra **version 1.5.0**. Tidligere versioner har det ikke, og iOS tilbyder dem aldrig kritiske advarsler, så opdater appen, før du slår indstillingen til.

Hvis du selv bygger appen, er entitlementet valgfrit. En provisioneringsprofil kan ikke bære et entitlement, som teamet ikke har fået tildelt, og et build, der erklærer et, det ikke kan bære, **kan ikke signeres**. Kun profilen `production` i `packages/MobileApp/eas.json` slår det til, fordi Apple har tildelt det til det team, der udgiver den officielle app. En fork, der signerer med sit eget Apple-team, skal fjerne den `env`-post, indtil Apple også tildeler det team entitlementet. Når det er sket, slår du det til ved build:

```bash
EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT=true npx expo prebuild
```

eller tilføj `EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT: "true"` til build-profilens `env`-blok i `packages/MobileApp/eas.json`.

Slå på enheden **Settings > Notifications > Critical On-Call Alerts** til i appen, og tillad kritiske advarsler, når iOS spørger. iOS tilføjer først en kontakt **Critical Alerts** for appen under **Settings > Notifications > OneUptime On-Call** i iOS-indstillingerne, efter at appen har bedt om tilladelsen, så den kontakt findes ikke, før du slår indstillingen til i appen. Afviser du forespørgslen, kan du tillade kritiske advarsler senere med den kontakt i iOS-indstillingerne.

På et build uden entitlementet viser iOS hverken forespørgsel eller kontakt, og appens indstillingsskærm siger, at denne version af appen ikke kan modtage kritiske advarsler. Den sender ikke personen ud for at lede efter en kontakt, som iOS ikke viser.
@tab Android
Android har intet godkendelsestrin hos producenten, men omgåelse af Forstyr ikke tildeles af brugeren på en systemskærm frem for via en forespørgsel i appen. Når en person slår indstillingen til, åbner appen **Settings > Notifications > Do Not Disturb access** for vedkommende og tjekker igen, når vedkommende vender tilbage.

I versioner nyere end 1.8.0 afspiller appen en kritisk advarsel som en **alarm** med telefonens alarmlydstyrke. Om den høres, afhænger af, hvordan telefonen er gjort lydløs:

| Telefonen står på | De fleste Android-telefoner | Samsung-telefoner |
| --- | --- | --- |
| Forstyr ikke, eller en tilstand, der slår det til | Ringer | Ringer, når telefonen står på Lyd |
| Vibration eller Lydløs | Ringer | Forbliver tavs |
| Forstyr ikke, der også gør alarmer tavse | Kan forblive tavs | Kan forblive tavs |

- **Samsung**: På Vibration og på Lydløs afspiller telefonen slet ingen notifikationslyde, så ingen advarsel ringer. Vil du have en stille nat, så lad den stå på Lyd, og slå Forstyr ikke eller en tilstand som Søvn til.
- **Forstyr ikke** lader alarmer komme igennem, medmindre nogen har slået dem fra i den. Hvor de er slået fra, ringer en advarsel stadig med den adgang, der er beskrevet ovenfor, så længe telefonen står på Lyd, og tilstanden ikke har sin egen liste over tilladte apps.

Appens indstillingsskærm siger, når noget på telefonen ville holde en advarsel tavs, og hvad du gør ved det. Til og med version 1.8.0 ringer en kritisk advarsel kun igennem Forstyr ikke og forbliver tavs på Vibration og på Lydløs på alle telefoner.

Serveren behøver ikke at blive opdateret til dette. Den angiver notifikationskanalen `oncall_critical`, eller den valgte alarms egen, som før, og appen afspiller advarslen på den alarmkanal, den har til den. Android fastfryser en kanals lyd, når kanalen oprettes første gang, så opdateringen kommer med nye kanaler og beholder den vigtighed, vibration og lyd, som en person havde valgt for de gamle.
:::

For at tjekke, at det virker, sender du en testnotifikation til enheden fra **Brugerindstillinger > Notifikationsmetoder > Push-notifikationer**. Når enheden har kritiske advarsler slået til, sendes testen også som en kritisk advarsel – så gør telefonen lydløs først, sådan som den er om natten, og du hører, om en rigtig advarsel ville nå dig. Den samme liste viser, om hver enhed har kritiske advarsler slået til, og for en telefon, der ikke har, hvordan du slår dem til.

### Valg af alarmlyd

En kritisk alarm afspiller telefonens egen lyd til kritiske alarmer, medmindre personen vælger en anden. I appen tilbyder **Settings > Notifications > Alarm Sound**, som vises, når Critical On-Call Alerts er slået til, fem kraftigere alarmer, der er lavet til at vække folk: Klaxon, Siren, Digital alarm, Smoke alarm og Rising alarm, der starter svagt og bliver ved med at blive højere. Hver af dem kan afspilles, før den vælges. Valget hører til enheden og gemmes i `UserPush.criticalAlertSound`, og testnotifikationen afspiller den også.

- **iOS**: Alarmen angiver lyden, og iOS afspiller den fra appen gennem lydløs tilstand med den lydstyrke, der er valgt på samme skærm: 25 %, 50 %, 75 % eller 100 %, som er standard. Lydstyrken gemmes i `UserPush.criticalAlertVolume`.
- **Android**: Hver alarm har sin egen notifikationskanal, fordi Android fastlægger en kanals lyd, når kanalen oprettes. Serveren angiver den valgte alarms kanal (`oncall_critical_klaxon`, `oncall_critical_siren` og så videre), og advarslen spiller med telefonens alarmlydstyrke.

En enhed beholder systemlyden, indtil den kører en version af appen, der tilbyder valget, så en ældre app aldrig får sendt en alarm, den ikke har.

På Android får **Ring Until Answered** under Alarm Sound, i versioner nyere end 1.8.0, en kritisk advarsel til at ringe, til personen åbner eller afviser den, i op til 10 minutter. Det er slået fra, til personen slår det til, og valget bliver på telefonen: serveren sender advarslen som før. iOS afspiller en advarsels lyd én gang.

### Gentagelse af en alarm, indtil den bekræftes

En push-regel kan sende sin advarsel igen, indtil nogen bekræfter den. Under **Brugerindstillinger > Sådan når man mig** indstiller du **Gentag indtil bekræftelse**, når du tilføjer en push-regel, eller ændrer det senere i reglens række: hvert minut eller hvert 2., 3., 5., 10., 15. eller 30. minut. Advarslen sendes igen med det interval, højst 10 gange mere, og stopper, så snart hændelsen, advarslen eller episoden er bekræftet. Et tilkald, der fortsætter efter en bekræftelse, som et nyt tilkald, gentages, indtil nogen, det har tilkaldt, svarer, eller hændelsen, advarslen eller episoden er løst: [Når flere politikker tilkalder](/docs/on-call/policies#når-flere-politikker-tilkalder) nævner dem. Gemt pr. regel i `UserNotificationRule.repeatEveryMinutes`, hvor 0, som er standard, sender advarslen én gang.

## Fejlfinding

### Push-notifikationer kommer ikke frem

- Sørg for, at mobilappen er bygget med EAS Build (Expo Go understøtter ikke push-notifikationer)
- Bekræft, at enheden er registreret i tabellen `UserPush` i din database
- Tjek OneUptimes serverlogs for fejl fra Expo Push API
- Bekræft, at enheden har en aktiv internetforbindelse og har notifikationstilladelser slået til
- Tjek **Brugerindstillinger > Notifikationsmetoder > Push-notifikationer**: En enhed markeret **Modtager ikke notifikationer** er holdt op med at modtage dem og skal registreres igen (se nedenfor)

### Ingen kontakt til Critical Alerts i iOS-indstillingerne

- Opdater OneUptime On-Call fra App Store. Versioner før 1.5.0 blev bygget uden Apples entitlement til kritiske advarsler, og iOS viser slet ingen kontakt Critical Alerts for dem
- Slå **Settings > Notifications > Critical On-Call Alerts** til i appen. iOS tilføjer først kontakten til sine egne indstillinger, efter at appen har bedt om tilladelsen, og appen beder om den, når denne indstilling slås til
- At fjerne og tilføje vagtnotifikationsregler eller push-enheder igen ændrer ikke på dette. Indstillingen hører til appen på enheden, ikke til en regel

### Kritiske advarsler tilsidesætter ikke lydløs tilstand

- Tjek, at kontakten er slået til for **den** enhed – indstillingen gælder pr. enhed, og en geninstallation eller en ny telefon, der er sat op fra bunden, opretter en ny enhedsregistrering (en telefon, der er sat op fra en sikkerhedskopi af den gamle, overtager den gamle telefons registrering, så snart den ikke længere modtager notifikationer, med den indstilling, appen havde)
- Tjek vagtreglen for den alvorlighed under **Brugerindstillinger > Sådan når man mig**: en push-regel på ”Normal” følger telefonens lydindstillinger, uanset hvad enhedens kontakt siger
- **iOS**: Bekræft, at buildet bærer Apples entitlement til kritiske advarsler (se ovenfor), og at Critical Alerts er tilladt under iOS Settings > Notifications > OneUptime On-Call
- **Android**: Opdater OneUptime On-Call. Til og med version 1.8.0 forbliver en kritisk advarsel tavs på en telefon sat til vibration eller lydløs, uanset appens indstillinger
- **Samsung**: Lad telefonen stå på Lyd. På Vibration og på Lydløs afspiller den slet ingen notifikationslyde, uanset appens indstillinger; Forstyr ikke, eller en tilstand som Søvn, holder natten stille og lader advarsler ringe
- **Android**: Bekræft, at appen har adgang til Forstyr ikke under Settings > Notifications > Do Not Disturb access, og at alarmer er tilladt i Forstyr ikke og i alle tilstande, der slår det til
- **Android**: Hvis du har valgt en alarmlyd, skal dens egen notifikationskanal også have lov til at tilsidesætte Forstyr ikke; appens skærm Alarm Sound siger det, når den ikke har det
- Indstillingsskærmen siger, hvilken af disse der mangler; den læser den aktuelle tilstand tilbage fra operativsystemet i stedet for at stole på, hvad appen sidst bad om, og fortæller serveren, hvad den finder

### Pushes markeret "ikke leveret"

At Expo accepterer et push, betyder ikke, at det nåede enheden: Apple eller Google kan stadig afvise det. OneUptime læser hvert mobilt pushs leveringskvittering omkring 15 minutter efter afsendelsen, gennem push-relayet, når `EXPO_ACCESS_TOKEN` ikke er sat. Når kvitteringen melder en fejl, skifter push-loggen og alarmens vagttidslinje fra sendt til **Push notification not delivered** med Expos fejlkode:

- `DeviceNotRegistered`: Mobilappen er fjernet fra enheden, eller dens push-token er ikke længere gyldigt. Se næste afsnit.
- `MessageRateExceeded`: Der blev sendt for mange notifikationer til enheden på kort tid. Senere pushes til den sendes som normalt.
- `MessageTooBig`: Notifikationen var større, end push-tjenester accepterer. OneUptime forkorter notifikationer, så de passer, så det burde ikke ske; giv besked, hvis det gør.
- `InvalidCredentials` eller `MismatchSenderId`: Push-loginoplysningerne for det Expo-projekt, der sendte pushet, er ikke gyldige. Med `EXPO_ACCESS_TOKEN` tjekker du dit Expo-projekts push-loginoplysninger; med standardrelayet kontakter du OneUptimes support. Alle push til den slags telefon fejler så, så Admin Dashboard siger også, at push fejler.

Når Expo afviser et push med det samme, giver push-loggen årsagen med det samme. Gennem push-relayet virker det også: Relayet sender Expos fejlkode videre i stedet for at svare med en serverfejl.

### "DeviceNotRegistered"-fejl i logs

Expo melder `DeviceNotRegistered`, når mobilappen er fjernet fra enheden, eller enhedens push-token ikke længere er gyldigt. Som regel står det i et pushs leveringskvittering, som OneUptime læser omkring 15 minutter efter pushet, og nogle gange afviser Expo pushet med det samme. Uanset hvad holder OneUptime op med at sende til den enhed. Den markeres som ikke modtagende i stedet for at blive slettet, så dens notifikationsregler bliver, og push-loggen og vagttidslinjen for den alarm, der ikke kom frem, siger hvorfor. **Brugerindstillinger > Notifikationsmetoder > Push-notifikationer** viser den som **Modtager ikke notifikationer**. Ejerens andre enheder og notifikationsmetoder alarmeres stadig.

For at få enheden tilbage åbner du mobilappen på den, mens du er logget ind. Appen registrerer sig igen, hvilket fornyer dens push-token hos Expo, og enheden modtager igen notifikationer med sine regler. Er appen fjernet, så installer den igen og log ind. En kvittering for et push, der blev sendt, før appen registrerede sig igen, markerer ikke enheden. Når en opdateret mobilapp sættes op på en ny telefon fra en sikkerhedskopi af den gamle, fortæller den OneUptime det push-token, den havde før; hvis den gamle telefons enhed ikke længere modtager notifikationer, overtager den nye telefon den med dens regler.

Gennem push-relayet (intet `EXPO_ACCESS_TOKEN`) virker det på samme måde: Relayet melder `DeviceNotRegistered`, når det sender et push, og læser de leveringskvitteringer, som din instans spørger om.

Hvis intet af dette hjælper, så kontakt os på [hello@oneuptime.com](mailto:hello@oneuptime.com) med fejlene fra dine OneUptime-logs.

### Admin Dashboard siger, at push fejler

Admin Dashboard siger, at push fejler, når serverens egne push-notifikationer er holdt op med at blive sendt: push-relayet, Expo Push eller Web Push afviste dem eller kunne ikke nås. Det siger det også, når en leveringskvittering siger, at Apple eller Google afviste push-loginoplysningerne, selv om Expo bliver ved med at tage imod pushene. Det står, siden hvornår, og hvad der blev svaret, eller hvad du skal gøre. Et push, som én enhed afviste, f.eks. til en app, der er afinstalleret, tæller ikke. Så snart et push bliver sendt igen, står push som virkende; efter afviste loginoplysninger dog først, når en kvittering siger, at et push til den slags telefon, iPhone eller Android, blev leveret, omkring 15 minutter efter at det blev sendt. Send et test-push for at tjekke det.

## Air-gapped push med UnifiedPush

Web Push i browseren (VAPID) leveres stadig gennem browserleverandørernes push-servere i skyen (`fcm.googleapis.com`, `push.services.mozilla.com`, `web.push.apple.com` og `notify.windows.com`), så Web Push i browseren virker ikke uden internetadgang.

En Android-telefon uden Google Play Services, eller på et netværk uden vej til internettet, kan i stedet få sine vagtalarmer gennem [UnifiedPush](https://unifiedpush.org). En push-app på telefonen, for eksempel [ntfy](https://docs.ntfy.sh), overtager arbejdet fra Googles push-tjeneste: Den holder forbindelsen til en push-server, som du selv driver, og OneUptime sender alarmerne til den server. Telefonen skal have en version af OneUptime On-Call, der er nyere end 1.8.0.

:::steps
1. Kør en push-server, for eksempel en selvhostet `ntfy`, hvor OneUptime og telefonerne kan nå den. Angiv din OneUptime-server i dens `visitor-request-limit-exempt-hosts`, så den tager imod mange alarmer på én gang.
2. Er adgangen til din `ntfy`-server begrænset, så lad alle skrive til de emner, den bruger til UnifiedPush: `ntfy access '*' 'up*' write-only`. Tilføj en bruger til telefonerne, som kan læse dem: `ntfy user add phones` og `ntfy access phones 'up*' read-only`.
3. Har push-serveren en privat adresse, så tillad OneUptime at sende til den: `webhooks.allowPrivateNetwork: true` i Helm eller `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` i Docker Compose. Er dens certifikat udstedt af din egen certifikatmyndighed, så sæt også `ssl.trustedCaBundle` eller `TRUSTED_CA_CERTIFICATES_FILE`.
4. Installér `ntfy`-appen på hver telefon, og åbn den én gang. Gør din server til standardserver i appens indstillinger, og tilføj brugeren dér, hvis adgangen er begrænset. Slå batterioptimering fra for appen.
5. Installér OneUptime On-Call, log ind, og tillad notifikationer. På en telefon uden Googles push-tjeneste registrerer appen sig selv hos push-appen. En telefon, der har Googles push-tjeneste, men ikke kan nå den, skal have appen bygget uden Google: `EXPO_ANDROID_DEGOOGLED=true`, se `packages/MobileApp/RELEASING.md`.
6. Luk appen, og send telefonen en test med **Testnotifikation** under **Brugerindstillinger > Notifikationsmetoder > Push-notifikationer**.
:::

Alarmerne ser ud og ringer, som når de kommer gennem Google, med kritiske advarsler og med knapper til at kvittere og eskalere. En OneUptime-server til og med 19.0.0 sender dem som almindelige notifikationer uden knapperne. Efter en genstart får en telefon ingen alarmer, før den er blevet låst op.

Hver alarm er krypteret til den telefon, den skal til (RFC 8291, `aes128gcm`), så push-serveren og push-appen kan ikke læse den. OneUptime sender ingen VAPID-nøgle, og en push-server, der kræver en, kan ikke bruges.

Svarer push-serveren HTTP `404` eller `410`, markerer OneUptime enheden som en, der ikke modtager notifikationer, og beholder dens vagtregler. Fjernes push-appen, eller afslutter den telefonens registrering, viser telefonen en notifikation om, at alarmer ikke længere når den, og hvad der skal gøres.

Til miljøer, der helt forbyder mobile runtimes på tværs af platforme, kan du bruge Enterprise Editions [brugerdefinerede notifikationskanaler](/docs/self-hosted/custom-notification-channels#mqtt-broker-som-transport) over MQTT sammen med [skabelonen Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) i ren Kotlin eller bruge en intern [SMS- og opkaldsgateway](/docs/self-hosted/sms-and-call-gateway).

## Næste trin

:::cards
- [Mobilapps](/docs/mobile-desktop-apps/index): Installer appen OneUptime On-Call, og log ind.
- [Fejlfinding i mobilappen](/docs/mobile-desktop-apps/faq-troubleshooting): Ret problemer med login og notifikationer på telefonen.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Bestem, hvem der alarmeres, og hvornår.
- [Adgang til privat netværk](/docs/self-hosted/private-network-access): Hvad din server må nå på dit eget netværk.
- [Metrikker for notifikationslevering](/docs/self-hosted/notification-delivery-metrics): Tæl de push-notifikationer, Apple og Google tager imod, og dem, de afviser.
:::
