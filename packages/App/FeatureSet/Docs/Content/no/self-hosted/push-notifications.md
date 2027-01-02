# Push-varslinger

OneUptime varsler folk på telefonen via mobilappen **OneUptime On-Call**, og i nettleseren via Web Push. Mobile pusher går gjennom **Expo Push**: En selvhostet instans sender dem som standard gjennom push-reléet til OneUptime, så den trenger utgående nettverkstilgang til reléet og ingen egne påloggingsdetaljer for Expo, Apple eller Google.

:::cards
- [Velg hvordan pusher sendes](#selvhostet-oppsett): Push-reléet, eller ditt eget Expo-tilgangstoken.
- [Åpne brannmuren](#nettverkstilgang): Adressene serveren din og enhetene til folkene dine når.
- [Ring gjennom lydløs modus](#kritiske-vaktvarsler-overstyre-lydløs-modus): La vaktvarsler høres på en telefon som er satt på lydløs.
- [Fiks pusher som aldri kommer frem](#feilsøking): Hva hver av feilene fra Expo betyr.
- [Slå av push](#slå-av-push-for-hele-serveren): Send ingenting gjennom Expo, reléet eller nettlesere.
- [Nå telefoner uten Google](#air-gapped-push-med-unifiedpush): Gjennom en push-app som ntfy, på ditt eget nettverk.
:::

## Slik fungerer det

```mermaid title="Slik når en push frem til en telefon eller en nettleser"
flowchart TB
    Server["OneUptime-serveren din"]
    Relay["Push-reléet<br/>til OneUptime"]
    Expo["Expo Push"]
    APNs["Apple APNs"]
    FCM["Google FCM"]
    Phone["Appen OneUptime<br/>On-Call"]
    PushService["Nettleserens<br/>push-tjeneste"]
    Browser["Nettleser"]
    Server -->|"ingen EXPO_ACCESS_TOKEN"| Relay
    Server -->|"EXPO_ACCESS_TOKEN satt"| Expo
    Relay --> Expo
    Expo --> APNs
    Expo --> FCM
    APNs --> Phone
    FCM --> Phone
    Server -->|"Web Push<br/>(VAPID)"| PushService
    PushService --> Browser
```

Mobilappen til OneUptime registrerer et Expo Push-token hos backend. Backend sender varslinger gjennom push-reléet til OneUptime, eller direkte til Expo når `EXPO_ACCESS_TOKEN` er konfigurert. Expo videresender meldingene til Apple APNs eller Google FCM for levering til enheten.

Web Push-varslinger bruker fortsatt VAPID-nøkler og Web Push-protokollen.

## Selvhostet oppsett

Med den offisielle mobilappen og standardreléet trenger ikke serveren påloggingsdetaljer for Expo. For direkte levering via Expo konfigurerer du `EXPO_ACCESS_TOKEN` med påloggingsdetaljer som passer til Expo-prosjektet til appen din. Web Push krever et VAPID-nøkkelpar, og OneUptime lager sitt eget.

| Variabel | Helm-verdi | Standard | Hva den gjør |
| --- | --- | --- | --- |
| `PUSH_NOTIFICATION_RELAY_URL` | `pushNotification.relayUrl` | `https://oneuptime.com/api/notification/push-relay/send` | Hvor mobile pusher går så lenge `EXPO_ACCESS_TOKEN` ikke er satt. |
| `EXPO_ACCESS_TOKEN` | `expo.accessToken` | Tom | Sender mobile pusher direkte til Expo, med tokenet til Expo-prosjektet ditt. |
| `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED` | `pushNotification.relayServerEnabled` | Tom | Videresender mobile pusher for andre OneUptime-servere, med `EXPO_ACCESS_TOKEN` til denne serveren. Tom betyr av, med mindre `BILLING_ENABLED` er `true`. |
| `VAPID_PUBLIC_KEY` | `vapid.publicKey` | Tom | Den offentlige halvdelen av nøkkelparet som nettlesere abonnerer med. |
| `VAPID_PRIVATE_KEY` | `vapid.privateKey` | Tom | Den private halvdelen, som signerer hver Web Push. |
| `VAPID_SUBJECT` | `vapid.subject` | Tom | En kontaktadresse som push-tjenestene til nettleserne kan nå deg på: en `https://`-adresse, eller `mailto:` og en e-postadresse. Tom betyr `https://` og din `HOST`. |

Så lenge begge nøklene er tomme, lager OneUptime nøkkelparet selv: `npm start` skriver et inn i `config.env`, og alle andre steder, som på Kubernetes, lager OneUptime et ved første oppstart og tar vare på det i databasen sin, med den private nøkkelen kryptert. Vil du bruke ditt eget nøkkelpar, setter du begge nøklene. Ta vare på nøkkelparet: Nettlesere som abonnerte med ett nøkkelpar, slutter å motta pusher når det endres.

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

:::details Oppbevar den private nøkkelen i en Secret
`vapid.privateKey` legger den private nøkkelen i utgivelsens verdier, som Helm lagrer med hver revisjon. For å holde den utenfor dem, legg den i en Kubernetes-Secret i navnerommet til OneUptime, under `privateKey`, og oppgi navnet på den Secreten i stedet:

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

Sett `vapid.privateKey` eller `vapid.existingSecret.name`, ikke begge: chartet avviser de to sammen. Hvis Secreten din har den private nøkkelen under en annen nøkkel, oppgir du den nøkkelen i `vapid.existingSecret.privateKeyKey`. Den offentlige nøkkelen blir værende i `vapid.publicKey`: alle nettlesere får den.
:::
:::

## Nettverkstilgang

| Retning | Mål | Protokoll / port | Når det kreves |
| --- | --- | --- | --- |
| OneUptime → standard push-relé | `https://oneuptime.com/api/notification/push-relay/send`, `https://oneuptime.com/api/notification/push-relay/receipts` | HTTPS / TCP 443 | Mobil push når `EXPO_ACCESS_TOKEN` ikke er satt. |
| OneUptime → Expo | `https://exp.host/--/api/v2/push/send`, `https://exp.host/--/api/v2/push/getReceipts` | HTTPS / TCP 443 | Direkte mobil push når `EXPO_ACCESS_TOKEN` er satt. |
| OneUptime → nettleserens push-tjeneste | HTTPS-endepunktet som er lagret i nettleserens push-abonnement | HTTPS / vanligvis TCP 443 | Web Push. |
| Mobilapp eller nettleser → OneUptime | Vertsnavnet ditt for OneUptime | HTTPS / TCP 443 | Logge på, registrere enheten og åpne varslingslenker. |
| OneUptime og telefonene → push-serveren din for UnifiedPush | Adressen til push-serveren du drifter | HTTPS eller HTTP / porten til push-serveren | Push til Android-telefoner gjennom UnifiedPush. |

Hvis du endrer `PUSH_NOTIFICATION_RELAY_URL`, tillater du vertsnavnet for målet og den konfigurerte porten. Et eget relé må implementere relé-API-et til OneUptime. Disse standardene og vekslingen mellom relé og direkte levering er definert i [konfigurasjonen til OneUptime](https://github.com/OneUptime/oneuptime/blob/main/config.example.env) og [push-tjenesten](https://github.com/OneUptime/oneuptime/blob/main/rust/crates/ou-notifications/src/push_support.rs). Direkte forespørsler til Expo bruker endepunktet som er dokumentert i [sendeveiledningen til Expo](https://docs.expo.dev/push-notifications/sending-notifications/). OneUptime leser leveringskvitteringer fra reléet på den samme adressen, med `/receipts` i stedet for `/send`. Et relé uten den ruten leverer fortsatt pusher; en enhet der appen er fjernet, blir da først oppdaget når en senere push til den blir avvist.

En selvhostet OneUptime-server videresender pusher for andre servere bare med `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED=true` og sin egen `EXPO_ACCESS_TOKEN`; uten innstillingen svarer den 404 på den adressen. Slå den bare på på serveren de andre OneUptime-serverne dine sender gjennom, og la bare de serverne nå den adressen.

For Web Push tillater du de faktiske vertene for abonnementsendepunktene til nettleserne teamet ditt bruker. OneUptime godtar `fcm.googleapis.com`, `android.googleapis.com`, `jmt17.google.com`, `push.services.mozilla.com`, `notify.windows.com` og `push.apple.com`, inkludert underdomenene deres. Typiske eksempler er `updates.push.services.mozilla.com` og `web.push.apple.com`. [Nettleserens push-abonnement](https://developer.mozilla.org/en-US/docs/Web/API/PushSubscription) gir målet; å tillate bare Expo eller reléet til OneUptime gjør ikke Web Push mulig.

Tillat DNS-oppslag og utgående TLS fra OneUptime-prosessen som sender varslinger. Klareringslageret dens må validere sertifikatet til målet, og proxyer må slippe API-forespørsler gjennom uten interaktiv autentisering. Push-leverandører kaller ingen webhook på OneUptime-serveren din, så serveren kan forbli privat når brukernes enheter når den via en VPN eller en annen privat tilkobling. En server uten tilgang til reléet sitt eller eksterne push-tjenester kan ikke levere disse varslingene.

Enhetenes tilkobling er et eget krav. iOS-enheter trenger tilgang til APNs, vanligvis TCP 5223 med TCP 443 som reserve; se [Apples gjeldende nettverkskrav](https://support.apple.com/en-us/102266) for målområder. Android-enheter trenger tilgang til FCM på TCP 5228–5230 og 443; bruk [Googles gjeldende veiledning om verter og brannmurer](https://firebase.google.com/docs/cloud-messaging/network-configuration). Disse enhetsportene trenger ikke åpnes innkommende på OneUptime, og serverens mobile flyt bruker reléet eller Expo i stedet for å koble seg direkte til APNs/FCM.

:::steps
1. Kontroller DNS og HTTPS fra containeren eller poden som sender varslinger, til målet for leveringsmåten din: reléet, Expo eller push-tjenesten til en nettleser.
2. Send en test fra **Brukerinnstillinger > Varslingsmetoder > Push-varslinger** med **Testvarsling**, og bekreft at den kommer frem til en registrert enhet. Test hver nettleser for seg for Web Push.
3. Se etter feil fra reléet, Expo eller Web Push i loggene til OneUptime; en vellykket innsending til API-et alene bekrefter ikke levering på enheten.
:::

For mobile pusher leser OneUptime også leveringskvitteringen fra Expo omtrent 15 minutter etter hver push: En push som aldri nådde enheten, vises da som ikke levert i push-loggen og, for et vaktvarsel, på vakttidslinjen.

## Sende en test-push

En hovedadministrator kan sjekke push fra serverens side: **Send test-push** under **Admin Dashboard > Innstillinger > Push-varslinger** sender en test-push til telefonene og nettleserne vedkommende har registrert, og til ingen andre. Når ingenting kan sendes, sier den hvorfor: Push er slått av, ingenting er registrert, eller serveren har ingen VAPID-nøkler for en nettleser.

## Slå av push for hele serveren

Hvis ingenting får forlate nettverket ditt gjennom Expo, push-reléet eller push-tjenesten til en nettleser, kan en hovedadministrator slå av push i **Admin Dashboard > Innstillinger > Push-varslinger**: Slå av **Send push notifications**, og bekreft.

Mens push er slått av:

- Ingenting pushes til telefoner eller nettlesere, i noe prosjekt. Det gjelder også telefoner som får vaktvarslene sine gjennom [UnifiedPush](#air-gapped-push-med-unifiedpush).
- Ingen enhet kan registreres. Fanen **Push-varslinger** til hver person under **Brukerinnstillinger > Varslingsmetoder** sier at push er slått av, og «Slik når man meg» tilbyr ingen push-enheter.
- En varsling gjennom en push-regel sendes ikke. Vaktloggen til personen sier `Push notification not sent: Push notifications are turned off on this server.`
- Beredskapen teller push-enheter som ubrukelige, og reserveløsningen hopper over dem. Den som bare har en push-enhet som verifisert metode, vises som utilgjengelig.

For fortsatt å nå folk på telefonen kan du legge til en [egendefinert kanal](/docs/self-hosted/custom-notification-channels) for din egen app eller gateway. Hver OneUptime-server leser bryteren på nytt innen 10 sekunder etter en endring. Når push slås på igjen, registreres enhetene på nytt fra mobilappen neste gang den starter, eller fra nettleseren. Enterprise Editions egendefinerte kanaler støtter både HTTP-webhooks og direkte [MQTT-brokere](/docs/self-hosted/custom-notification-channels#mqtt-broker-som-transport), slik at push-varslinger kan nå mobile enheter uten internettilgang.

## Kritiske vaktvarsler (overstyre lydløs modus)

Som standard følger en push-varsling telefonen: En telefon på lydløs forblir stille, og Ikke forstyrr holder varslingen tilbake. For den som har vakt, er det feil standard klokka tre om natta, så mobilappen tilbyr en innstilling per enhet – **Settings > Notifications > Critical On-Call Alerts** – som lar *bare vaktvarsler* spille av en lyd gjennom begge.

Omfanget er bevisst smalt. Bare varslinger som en varslingsregel for vakt lager, er aktuelle. Eierabonnementer, meldinger om nye notater, oppdateringer om tilstandsendringer og monitorvarslinger eskaleres aldri, uansett hva denne innstillingen sier.

```mermaid title="Når et vaktvarsel ringer gjennom lydløs modus"
flowchart TB
    Page["Et vaktvarsel"]
    Rule{"Står vaktregelen<br/>på «Kritisk varsel»?"}
    Device{"Critical On-Call Alerts<br/>på for denne enheten?"}
    OS{"Tillater telefonens system<br/>kritiske varsler?"}
    Loud["Spiller av en lyd til tross for<br/>lydløs modus og Ikke forstyrr"]
    Quiet["Leveres stille,<br/>som enhver annen push"]
    Page --> Rule
    Rule -->|"ja"| Device
    Rule -->|"nei"| Quiet
    Device -->|"ja"| OS
    Device -->|"nei"| Quiet
    OS -->|"ja"| Loud
    OS -->|"nei"| Quiet
```

Fire ting må alle være oppfylt for at et varsel skal overstyre lydløs modus. Mangler én av dem, blir varselet likevel levert – bare stille.

1. **Personen har slått det på for den enheten.** Lagret per enhet, av som standard, i `UserPush.isCriticalAlertEnabled`. Telefonen og nettbrettet til en person er separate valg. Versjoner av appen nyere enn 1.6.0 rapporterer det på nytt hver gang de åpnes, som slått av så lenge telefonens egne innstillinger ikke tillater kritiske varsler, slik at enhetslisten viser hva telefonen faktisk vil gjøre.
2. **Vaktregelen som sendte varselet, ber om det.** Under **Brukerinnstillinger > Slik når man meg** står hver regel som varsler en telefon, på «Kritisk varsel», som er standard, eller på «Normal», som følger lydinnstillingene på telefonen – slik kan en person bli vekket av en kritisk hendelse og varslet stille om en mindre. Lagret per regel i `UserNotificationRule.pushNotificationLevel`.
3. **Serveren merker varslingen som kritisk.** Den sender den kritiske lyd-payloaden til APNs pluss `interruptionLevel: critical` for iOS, og bruker en kritisk varslingskanal for Android: `oncall_critical`, eller den valgte alarmens egen kanal (se [Velge alarmlyd](#velge-alarmlyd)).
4. **Operativsystemet tillater det**, og det er her de to plattformene skiller seg.

:::tabs
@tab iOS
Kritiske varsler på iOS krever entitlementet `com.apple.developer.usernotifications.critical-alerts`, som Apple tildeler per utviklerkonto, etter søknad, til apper som varsler folk om hastende hendelser. Søk om det via [Apples søknadsskjema for Critical Alerts](https://developer.apple.com/contact/request/notifications-critical-alerts-entitlement/).

Den offisielle appen **OneUptime On-Call** i App Store har entitlementet fra **versjon 1.5.0**. Tidligere versjoner har det ikke, og iOS tilbyr dem aldri kritiske varsler, så oppdater appen før du slår på innstillingen.

Bygger du appen selv, er entitlementet valgfritt. En klargjøringsprofil kan ikke bære et entitlement teamet ikke har fått tildelt, og et bygg som erklærer et det ikke kan bære, **kan ikke signeres**. Bare profilen `production` i `packages/MobileApp/eas.json` slår det på, fordi Apple har tildelt det til teamet som publiserer den offisielle appen. En fork som signerer med sitt eget Apple-team, må fjerne den `env`-oppføringen til Apple tildeler entitlementet til det teamet også. Når det er gjort, slår du det på ved bygging:

```bash
EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT=true npx expo prebuild
```

eller legg til `EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT: "true"` i `env`-blokken til byggeprofilen i `packages/MobileApp/eas.json`.

Slå på **Settings > Notifications > Critical On-Call Alerts** i appen på enheten, og tillat kritiske varsler når iOS spør. iOS legger først til en bryter **Critical Alerts** for appen under **Settings > Notifications > OneUptime On-Call** i iOS-innstillingene etter at appen har bedt om tillatelsen, så den bryteren finnes ikke før du slår på innstillingen i appen. Avslår du forespørselen, kan du tillate kritiske varsler senere med den bryteren i iOS-innstillingene.

På et bygg uten entitlementet viser iOS verken forespørsel eller bryter, og innstillingsskjermen til appen sier at denne versjonen av appen ikke kan motta kritiske varsler. Den sender ikke personen ut for å lete etter en bryter iOS ikke viser.
@tab Android
Android har ikke noe godkjenningstrinn hos leverandøren, men omgåelse av Ikke forstyrr gis av brukeren på en systemskjerm i stedet for via en forespørsel i appen. Når en person slår på innstillingen, åpner appen **Settings > Notifications > Do Not Disturb access** for vedkommende og sjekker igjen når vedkommende kommer tilbake.

I versjoner nyere enn 1.8.0 spiller appen et kritisk varsel som en **alarm**, med alarmvolumet på telefonen. Om det høres, kommer an på hvordan telefonen er gjort stille:

| Telefonen står på | De fleste Android-telefoner | Samsung-telefoner |
| --- | --- | --- |
| Ikke forstyrr, eller en modus som slår det på | Ringer | Ringer, når telefonen står på Lyd |
| Vibrer eller Lydløs | Ringer | Forblir stille |
| Ikke forstyrr som også demper alarmer | Kan forbli stille | Kan forbli stille |

- **Samsung**: På Vibrer og på Lydløs spiller telefonen ingen varslingslyder i det hele tatt, så ingen varsler ringer. Vil du ha en rolig natt, lar du den stå på Lyd og slår på Ikke forstyrr, eller en modus som Søvn.
- **Ikke forstyrr** slipper alarmer gjennom, med mindre noen har slått dem av der. Der de er slått av, ringer et varsel likevel med tilgangen som er beskrevet ovenfor, så lenge telefonen står på Lyd og modusen ikke har sin egen liste over tillatte apper.

Appens innstillingsskjerm sier fra når noe på telefonen ville holdt et varsel stille, og hva du gjør med det. Til og med versjon 1.8.0 ringer et kritisk varsel bare gjennom Ikke forstyrr, og forblir stille på Vibrer og på Lydløs på alle telefoner.

Serveren trenger ikke å oppdateres for dette. Den oppgir varslingskanalen `oncall_critical`, eller kanalen til den valgte alarmen, som før, og appen spiller varslingen på alarmkanalen den har for den. Android fryser lyden til en kanal når kanalen opprettes første gang, så oppdateringen kommer med nye kanaler og beholder viktigheten, vibrasjonen og lyden noen hadde valgt for de gamle.
:::

For å sjekke at det virker, sender du en testvarsling til enheten fra **Brukerinnstillinger > Varslingsmetoder > Push-varslinger**. Når enheten har kritiske varsler slått på, sendes også testen som et kritisk varsel – så gjør telefonen stille først, slik den er om natten, og du hører om et ekte varsel ville nådd deg. Den samme listen viser om hver enhet har kritiske varsler slått på, og for en telefon som ikke har det, hvordan du slår dem på.

### Velge alarmlyd

Et kritisk varsel spiller telefonens egen lyd for kritiske varsler, med mindre personen velger en annen. I appen tilbyr **Settings > Notifications > Alarm Sound**, som vises når Critical On-Call Alerts er slått på, fem kraftigere alarmer laget for å vekke folk: Klaxon, Siren, Digital alarm, Smoke alarm og Rising alarm, som starter svakt og blir stadig høyere. Hver av dem kan spilles av før den velges. Valget hører til enheten og lagres i `UserPush.criticalAlertSound`, og testvarselet spiller den også.

- **iOS**: Varselet oppgir lyden, og iOS spiller den fra appen gjennom lydløs modus med lydstyrken som er valgt på samme skjerm: 25 %, 50 %, 75 % eller 100 %, som er standard. Lydstyrken lagres i `UserPush.criticalAlertVolume`.
- **Android**: Hver alarm har sin egen varslingskanal, fordi Android fastsetter lyden til en kanal når kanalen opprettes. Serveren oppgir kanalen til den valgte alarmen (`oncall_critical_klaxon`, `oncall_critical_siren` og så videre), og varslingen spilles med alarmvolumet på telefonen.

En enhet beholder systemlyden til den kjører en versjon av appen som tilbyr valget, så en eldre app får aldri tilsendt en alarm den ikke har.

På Android lar **Ring Until Answered** under Alarm Sound, i versjoner nyere enn 1.8.0, et kritisk varsel ringe til personen åpner eller avviser det, i opptil 10 minutter. Det er av til personen slår det på, og valget blir på telefonen: serveren sender varselet som før. iOS spiller lyden til et varsel én gang.

### Gjenta et varsel til det bekreftes

En push-regel kan sende varselet sitt på nytt til noen bekrefter det. Under **Brukerinnstillinger > Slik når man meg** angir du **Gjenta til det bekreftes** når du legger til en push-regel, eller endrer det senere i regelens rad: hvert minutt, eller hvert 2., 3., 5., 10., 15. eller 30. minutt. Varselet sendes på nytt med det intervallet, høyst 10 ganger til, og stopper så snart hendelsen, varselet eller episoden er bekreftet. En tilkalling som fortsetter etter en bekreftelse, som en ny varsling, gjentas til noen den har tilkalt, svarer, eller hendelsen, varselet eller episoden er løst: [Når flere policyer tilkaller](/docs/on-call/policies#når-flere-policyer-tilkaller) nevner dem. Lagret per regel i `UserNotificationRule.repeatEveryMinutes`, der 0, som er standard, sender varselet én gang.

## Feilsøking

### Push-varslinger kommer ikke frem

- Sørg for at mobilappen er bygget med EAS Build (Expo Go støtter ikke push-varslinger)
- Kontroller at enheten er registrert i tabellen `UserPush` i databasen din
- Sjekk serverloggene til OneUptime for feil fra Expo Push API
- Bekreft at enheten har en aktiv internettforbindelse og at varslingstillatelser er slått på
- Sjekk **Brukerinnstillinger > Varslingsmetoder > Push-varslinger**: En enhet merket **Mottar ikke varslinger** har sluttet å motta dem og må registreres på nytt (se nedenfor)

### Ingen bryter for Critical Alerts i iOS-innstillingene

- Oppdater OneUptime On-Call fra App Store. Versjoner før 1.5.0 ble bygget uten Apples entitlement for kritiske varsler, og iOS viser ingen bryter Critical Alerts for dem i det hele tatt
- Slå på **Settings > Notifications > Critical On-Call Alerts** i appen. iOS legger først til bryteren i sine egne innstillinger etter at appen har bedt om tillatelsen, og appen ber om den når denne innstillingen slås på
- Å fjerne og legge til varslingsregler for vakt eller push-enheter på nytt endrer ikke dette. Innstillingen hører til appen på enheten, ikke til en regel

### Kritiske varsler overstyrer ikke lydløs modus

- Sjekk at bryteren er på for **den** enheten – innstillingen gjelder per enhet, og en ny installasjon eller en ny telefon satt opp fra bunnen av oppretter en ny enhetsregistrering (en telefon satt opp fra en sikkerhetskopi av den gamle tar over registreringen til den gamle telefonen så snart den ikke lenger mottar varslinger, med innstillingen appen hadde)
- Sjekk vaktregelen for den alvorlighetsgraden under **Brukerinnstillinger > Slik når man meg**: en push-regel på «Normal» følger lydinnstillingene på telefonen, uansett hva bryteren på enheten sier
- **iOS**: Bekreft at bygget har Apples entitlement for kritiske varsler (se ovenfor), og at Critical Alerts er tillatt under iOS Settings > Notifications > OneUptime On-Call
- **Android**: Oppdater OneUptime On-Call. Til og med versjon 1.8.0 forblir et kritisk varsel stille på en telefon satt til vibrering eller lydløs, uansett hva som er innstilt i appen
- **Samsung**: La telefonen stå på Lyd. På Vibrer og på Lydløs spiller den ingen varslingslyder i det hele tatt, uansett hva som er innstilt i appen; Ikke forstyrr, eller en modus som Søvn, holder natten rolig og lar varsler ringe
- **Android**: Bekreft at appen har tilgang til Ikke forstyrr under Settings > Notifications > Do Not Disturb access, og at alarmer er tillatt i Ikke forstyrr og i hver modus som slår det på
- **Android**: Hvis du har valgt en alarmlyd, må også dens egen varslingskanal få lov til å overstyre Ikke forstyrr; appens skjerm Alarm Sound sier fra når den ikke har det
- Innstillingsskjermen sier hvilken av disse som mangler; den leser den gjeldende tilstanden tilbake fra operativsystemet i stedet for å stole på det appen sist ba om, og forteller serveren hva den finner

### Pusher merket «ikke levert»

At Expo godtar en push, betyr ikke at den nådde enheten: Apple eller Google kan fortsatt avvise den. OneUptime leser leveringskvitteringen for hver mobil push omtrent 15 minutter etter sending, gjennom push-reléet når `EXPO_ACCESS_TOKEN` ikke er satt. Når kvitteringen melder en feil, endres push-loggen og vakttidslinjen til varslingen fra sendt til **Push notification not delivered**, med feilkoden fra Expo:

- `DeviceNotRegistered`: Mobilappen er fjernet fra enheten, eller push-tokenet er ikke lenger gyldig. Se neste avsnitt.
- `MessageRateExceeded`: Det ble sendt for mange varslinger til enheten på kort tid. Senere pusher til den sendes som vanlig.
- `MessageTooBig`: Varslingen var større enn push-tjenester godtar. OneUptime forkorter varslinger så de passer, så dette bør ikke skje; si fra hvis det gjør det.
- `InvalidCredentials` eller `MismatchSenderId`: Push-påloggingsdetaljene til Expo-prosjektet som sendte pushen, er ikke gyldige. Med `EXPO_ACCESS_TOKEN` sjekker du push-påloggingsdetaljene til Expo-prosjektet ditt; med standardreléet kontakter du støtten til OneUptime. Da feiler hver push til den typen telefon, så Admin Dashboard sier også at push feiler.

Når Expo avviser en push med en gang, gir push-loggen årsaken umiddelbart. Gjennom push-reléet virker dette også: Reléet sender feilkoden fra Expo videre i stedet for å svare med en serverfeil.

### «DeviceNotRegistered»-feil i loggene

Expo melder `DeviceNotRegistered` når mobilappen er fjernet fra enheten eller enhetens push-token ikke lenger er gyldig. Vanligvis står det i leveringskvitteringen til en push, som OneUptime leser omtrent 15 minutter etter pushen, og noen ganger avviser Expo pushen med en gang. Uansett slutter OneUptime å sende til den enheten. Den merkes som at den ikke mottar varslinger i stedet for å bli slettet, så varslingsreglene blir værende, og push-loggen og vakttidslinjen til varslingen som ikke kom frem, sier hvorfor. **Brukerinnstillinger > Varslingsmetoder > Push-varslinger** viser den som **Mottar ikke varslinger**. Eierens andre enheter og varslingsmetoder varsles fortsatt.

For å få enheten tilbake åpner du mobilappen på den mens du er pålogget. Appen registrerer seg på nytt, noe som fornyer push-tokenet hos Expo, og enheten mottar varslinger igjen med reglene sine. Er appen fjernet, installerer du den på nytt og logger på. En kvittering for en push som ble sendt før appen registrerte seg på nytt, merker ikke enheten. Når en oppdatert mobilapp settes opp på en ny telefon fra en sikkerhetskopi av den gamle, forteller den OneUptime push-tokenet den hadde før; hvis enheten til den gamle telefonen ikke lenger mottar varslinger, tar den nye telefonen den over med reglene sine.

Gjennom push-reléet (ingen `EXPO_ACCESS_TOKEN`) virker dette på samme måte: Reléet melder `DeviceNotRegistered` når det sender en push, og leser leveringskvitteringene instansen din spør det om.

Hvis ingenting av dette hjelper, kontakter du oss på [hello@oneuptime.com](mailto:hello@oneuptime.com) med feilene fra OneUptime-loggene dine.

### Admin Dashboard sier at push feiler

Admin Dashboard sier at push feiler når serverens egne push-varslinger har sluttet å gå ut: push-reléet, Expo Push eller Web Push avviste dem, eller kunne ikke nås. Det sier det også når en leveringskvittering sier at Apple eller Google avviste push-påloggingsdetaljene, selv om Expo fortsetter å godta pushene. Det står siden når, og hva som ble svart eller hva du skal gjøre. En push som én enhet avviste, for eksempel en til en app som er avinstallert, teller ikke. Så snart en push går ut igjen, står push som i orden; etter avviste påloggingsdetaljer først når en kvittering sier at en push til den typen telefon, iPhone eller Android, ble levert, omtrent 15 minutter etter at den ble sendt. Send en test-push for å sjekke det.

## Air-gapped push med UnifiedPush

Web Push i nettleseren (VAPID) leveres fortsatt gjennom nettleserleverandørenes push-servere i skyen (`fcm.googleapis.com`, `push.services.mozilla.com`, `web.push.apple.com` og `notify.windows.com`), så Web Push i nettleseren virker ikke uten internettilgang.

En Android-telefon uten Google Play Services, eller på et nettverk uten vei til internett, kan få vaktvarslene sine gjennom [UnifiedPush](https://unifiedpush.org) i stedet. En push-app på telefonen, for eksempel [ntfy](https://docs.ntfy.sh), gjør jobben til push-tjenesten fra Google: Den holder forbindelsen til en push-server du drifter selv, og OneUptime sender varslene til den serveren. Telefonen trenger en versjon av OneUptime On-Call som er nyere enn 1.8.0.

:::steps
1. Kjør en push-server, for eksempel en selvhostet `ntfy`, der OneUptime og telefonene når den. Oppgi OneUptime-serveren din i `visitor-request-limit-exempt-hosts`, så push-serveren tar imot mange varsler på én gang.
2. Er tilgangen til `ntfy`-serveren din begrenset, lar du alle skrive til emnene den bruker for UnifiedPush: `ntfy access '*' 'up*' write-only`. Legg til en bruker for telefonene, som kan lese dem: `ntfy user add phones` og `ntfy access phones 'up*' read-only`.
3. Har push-serveren en privat adresse, tillater du OneUptime å sende til den: `webhooks.allowPrivateNetwork: true` i Helm eller `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` i Docker Compose. Er sertifikatet signert av din egen sertifikatutsteder, setter du også `ssl.trustedCaBundle` eller `TRUSTED_CA_CERTIFICATES_FILE`.
4. Installer `ntfy`-appen på hver telefon, og åpne den én gang. Gjør serveren din til standardserver i innstillingene til appen, og legg til brukeren der hvis tilgangen er begrenset. Slå av batterioptimalisering for appen.
5. Installer OneUptime On-Call, logg inn og tillat varslinger. På en telefon uten push-tjenesten fra Google registrerer appen seg selv hos push-appen. En telefon som har push-tjenesten fra Google, men ikke når den, trenger appen bygget uten Google: `EXPO_ANDROID_DEGOOGLED=true`, se `packages/MobileApp/RELEASING.md`.
6. Lukk appen, og send telefonen en test med **Testvarsling** under **Brukerinnstillinger > Varslingsmetoder > Push-varslinger**.
:::

Varslene ser ut og ringer som gjennom Google, med kritiske varsler og med knapper for å bekrefte og eskalere. En OneUptime-server til og med 19.0.0 sender dem som vanlige varslinger uten knappene. Etter en omstart får en telefon ingen varsler før den er låst opp én gang.

Hvert varsel er kryptert for telefonen det går til (RFC 8291, `aes128gcm`), så push-serveren og push-appen kan ikke lese det. OneUptime sender ingen VAPID-nøkkel, og en push-server som krever en, kan ikke brukes.

Svarer push-serveren HTTP `404` eller `410`, merker OneUptime enheten som en som ikke mottar varslinger, og beholder vaktreglene dens. Fjernes push-appen, eller avslutter den registreringen til telefonen, viser telefonen en varsling om at vaktvarsler ikke lenger når den, og hva som må gjøres.

For miljøer som helt forbyr mobile kjøremiljøer på tvers av plattformer, kan du bruke Enterprise Editions [egendefinerte varslingskanaler](/docs/self-hosted/custom-notification-channels#mqtt-broker-som-transport) over MQTT sammen med [malen Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) i ren Kotlin, eller bruke en intern [SMS- og anropsgateway](/docs/self-hosted/sms-and-call-gateway).

## Neste steg

:::cards
- [Mobilapper](/docs/mobile-desktop-apps/index): Installer appen OneUptime On-Call og logg på.
- [Feilsøking for mobilappen](/docs/mobile-desktop-apps/faq-troubleshooting): Løs problemer med pålogging og varslinger på telefonen.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Bestem hvem som varsles, og når.
- [Tilgang til privat nettverk](/docs/self-hosted/private-network-access): Hva serveren din kan nå i ditt eget nettverk.
- [Målinger for varslingslevering](/docs/self-hosted/notification-delivery-metrics): Tell pushvarslingene Apple og Google tar imot, og dem de avviser.
:::
