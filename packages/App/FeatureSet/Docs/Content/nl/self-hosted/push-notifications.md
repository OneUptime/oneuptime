# Pushmeldingen

OneUptime waarschuwt mensen op hun telefoon via de mobiele app **OneUptime On-Call**, en in hun browser via Web Push. Mobiele pushes lopen via **Expo Push**: een zelf gehoste instantie stuurt ze standaard via de push-relay van OneUptime, en heeft dus uitgaande netwerktoegang tot de relay nodig en geen eigen inloggegevens voor Expo, Apple of Google.

:::cards
- [Kies hoe pushes worden verstuurd](#zelf-gehoste-inrichting): De push-relay, of uw eigen Expo-toegangstoken.
- [Open de firewall](#netwerktoegang): De adressen die uw server en de apparaten van uw mensen bereiken.
- [Laat het klinken in de stille modus](#kritieke-dienstmeldingen-stille-modus-doorbreken): Laat dienstmeldingen klinken op een gedempte telefoon.
- [Los pushes op die nooit aankomen](#problemen-oplossen): Wat elke fout van Expo betekent.
- [Zet push uit](#push-uitzetten-voor-de-hele-server): Verstuur niets via Expo, de relay of browsers.
- [Telefoons zonder Google oproepen](#push-zonder-internettoegang-met-unifiedpush): Via een push-app zoals ntfy, in uw eigen netwerk.
:::

## Hoe het werkt

```mermaid title="Hoe een push een telefoon of browser bereikt"
flowchart TB
    Server["Uw OneUptime-server"]
    Relay["Push-relay<br/>van OneUptime"]
    Expo["Expo Push"]
    APNs["Apple APNs"]
    FCM["Google FCM"]
    Phone["App OneUptime On-Call"]
    PushService["De pushdienst<br/>van de browser"]
    Browser["Browser"]
    Server -->|"geen EXPO_ACCESS_TOKEN"| Relay
    Server -->|"EXPO_ACCESS_TOKEN<br/>ingesteld"| Expo
    Relay --> Expo
    Expo --> APNs
    Expo --> FCM
    APNs --> Phone
    FCM --> Phone
    Server -->|"Web Push<br/>(VAPID)"| PushService
    PushService --> Browser
```

De mobiele app van OneUptime registreert een Expo-pushtoken bij de backend. De backend verstuurt meldingen via de push-relay van OneUptime, of rechtstreeks naar Expo wanneer `EXPO_ACCESS_TOKEN` is ingesteld. Expo stuurt de berichten door naar Apple APNs of Google FCM voor aflevering op het apparaat.

Web Push-meldingen gebruiken nog steeds VAPID-sleutels en het Web Push-protocol.

## Zelf gehoste inrichting

Met de officiële mobiele app en de standaardrelay heeft de server geen Expo-inloggegevens nodig. Voor rechtstreekse aflevering via Expo stelt u `EXPO_ACCESS_TOKEN` in met inloggegevens die passen bij het Expo-project van uw app. Web Push vereist een VAPID-sleutelpaar, en OneUptime maakt er zelf een.

| Variabele | Helm-waarde | Standaard | Wat het doet |
| --- | --- | --- | --- |
| `PUSH_NOTIFICATION_RELAY_URL` | `pushNotification.relayUrl` | `https://oneuptime.com/api/notification/push-relay/send` | Waar mobiele pushes heen gaan zolang `EXPO_ACCESS_TOKEN` niet is ingesteld. |
| `EXPO_ACCESS_TOKEN` | `expo.accessToken` | Leeg | Stuurt mobiele pushes rechtstreeks naar Expo, met het token van uw Expo-project. |
| `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED` | `pushNotification.relayServerEnabled` | Leeg | Stuurt mobiele pushes van andere OneUptime-servers door, met het `EXPO_ACCESS_TOKEN` van deze server. Leeg betekent uit, tenzij `BILLING_ENABLED` `true` is. |
| `VAPID_PUBLIC_KEY` | `vapid.publicKey` | Leeg | De openbare helft van het sleutelpaar waarmee browsers zich abonneren. |
| `VAPID_PRIVATE_KEY` | `vapid.privateKey` | Leeg | De privéhelft, die elke Web Push ondertekent. |
| `VAPID_SUBJECT` | `vapid.subject` | Leeg | Een contactadres waarop de pushdiensten van browsers u kunnen bereiken: een `https://`-adres, of `mailto:` en een e-mailadres. Leeg betekent `https://` en uw `HOST`. |

Zolang beide sleutels leeg zijn, maakt OneUptime het paar zelf: `npm start` schrijft er een in `config.env`, en overal elders, zoals op Kubernetes, maakt OneUptime er een bij de eerste start en bewaart het in zijn database, met de privésleutel versleuteld. Wilt u een eigen paar gebruiken, stel dan beide sleutels in. Bewaar het paar: browsers die zich met een sleutelpaar hebben geabonneerd, ontvangen geen pushes meer wanneer het verandert.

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

:::details De privésleutel in een Secret bewaren
`vapid.privateKey` bewaart de privésleutel in de values van de release, die Helm bij elke revisie opslaat. Om hem daarbuiten te houden, zet u hem in een Kubernetes-Secret in de namespace van OneUptime, onder `privateKey`, en geeft u in plaats daarvan dat Secret op:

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

Stel `vapid.privateKey` of `vapid.existingSecret.name` in, niet allebei: de chart weigert die twee samen. Staat de privésleutel in uw Secret onder een andere sleutel, geef die sleutel dan op in `vapid.existingSecret.privateKeyKey`. De openbare sleutel blijft in `vapid.publicKey`: elke browser krijgt hem.
:::
:::

## Netwerktoegang

| Richting | Bestemming | Protocol / poort | Wanneer nodig |
| --- | --- | --- | --- |
| OneUptime → standaard push-relay | `https://oneuptime.com/api/notification/push-relay/send`, `https://oneuptime.com/api/notification/push-relay/receipts` | HTTPS / TCP 443 | Mobiele push wanneer `EXPO_ACCESS_TOKEN` niet is ingesteld. |
| OneUptime → Expo | `https://exp.host/--/api/v2/push/send`, `https://exp.host/--/api/v2/push/getReceipts` | HTTPS / TCP 443 | Rechtstreekse mobiele push wanneer `EXPO_ACCESS_TOKEN` is ingesteld. |
| OneUptime → pushdienst van de browser | Het HTTPS-eindpunt uit het pushabonnement van de browser | HTTPS / normaal TCP 443 | Web Push. |
| Mobiele app of browser → OneUptime | Uw OneUptime-hostnaam | HTTPS / TCP 443 | Aanmelden, het apparaat registreren en meldingslinks openen. |
| OneUptime en de telefoons → uw pushserver voor UnifiedPush | Het adres van de pushserver die u draait | HTTPS of HTTP / de poort van de pushserver | Push naar Android-telefoons via UnifiedPush. |

Als u `PUSH_NOTIFICATION_RELAY_URL` wijzigt, sta dan de hostnaam van de bestemming en de ingestelde poort toe. Een eigen relay moet de relay-API van OneUptime implementeren. Deze standaardwaarden en de keuze tussen relay en rechtstreekse aflevering zijn vastgelegd in [de configuratie van OneUptime](https://github.com/OneUptime/oneuptime/blob/main/config.example.env) en [de pushservice](https://github.com/OneUptime/oneuptime/blob/main/rust/crates/ou-notifications/src/push_support.rs). Rechtstreekse verzoeken aan Expo gebruiken het eindpunt dat in [de verzendhandleiding van Expo](https://docs.expo.dev/push-notifications/sending-notifications/) staat. OneUptime leest afleverbewijzen bij de relay op hetzelfde adres, met `/receipts` in plaats van `/send`. Een relay zonder die route levert pushes nog steeds af; een apparaat waarvan de app is verwijderd, valt dan pas op wanneer een latere push ernaar wordt geweigerd.

Een zelf gehoste OneUptime-server stuurt pushes van andere servers alleen door met `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED=true` en een eigen `EXPO_ACCESS_TOKEN`; zonder deze instelling antwoordt hij op dat adres met 404. Zet de instelling alleen aan op de server waarlangs uw andere OneUptime-servers versturen, en laat alleen die servers dat adres bereiken.

Sta voor Web Push de werkelijke hosts van de abonnementseindpunten toe voor de browsers die uw team gebruikt. OneUptime accepteert `fcm.googleapis.com`, `android.googleapis.com`, `jmt17.google.com`, `push.services.mozilla.com`, `notify.windows.com` en `push.apple.com`, inclusief hun subdomeinen. Typische voorbeelden zijn `updates.push.services.mozilla.com` en `web.push.apple.com`. Het [pushabonnement van de browser](https://developer.mozilla.org/en-US/docs/Web/API/PushSubscription) levert de bestemming; alleen Expo of de relay van OneUptime toestaan maakt Web Push niet mogelijk.

Sta DNS-resolutie en uitgaand TLS toe vanuit het OneUptime-proces dat meldingen verstuurt. Zijn trust store moet het certificaat van de bestemming valideren, en proxy's moeten API-verzoeken doorlaten zonder interactieve authenticatie. Pushproviders roepen geen webhook aan op uw OneUptime-server, dus de server kan privé blijven wanneer de apparaten van gebruikers er via een VPN of een andere privéverbinding bij kunnen. Een server zonder toegang tot zijn relay of externe pushdiensten kan deze meldingen niet afleveren.

De connectiviteit van apparaten is een aparte vereiste. iOS-apparaten hebben toegang tot APNs nodig, meestal TCP 5223 met TCP 443 als terugvaloptie; de bestemmingsbereiken staan in [de actuele netwerkvereisten van Apple](https://support.apple.com/en-us/102266). Android-apparaten hebben toegang tot FCM nodig op TCP 5228–5230 en 443; gebruik [de actuele richtlijnen van Google voor hosts en firewalls](https://firebase.google.com/docs/cloud-messaging/network-configuration). Deze apparaatpoorten hoeven op OneUptime niet inkomend te worden geopend, en de serverkant gebruikt de relay of Expo in plaats van rechtstreeks verbinding te maken met APNs/FCM.

:::steps
1. Controleer DNS en HTTPS vanaf de container of pod die meldingen verstuurt naar de bestemming van uw afleverwijze: de relay, Expo of de pushdienst van een browser.
2. Stuur een test vanuit **Gebruikersinstellingen > Meldingsmethoden > Pushmeldingen** met **Testmelding**, en controleer of hij op een geregistreerd apparaat aankomt. Test voor Web Push elke browser afzonderlijk.
3. Controleer fouten van de relay, Expo of Web Push in de logs van OneUptime; een geslaagde indiening bij de API alleen bevestigt de aflevering op het apparaat niet.
:::

Bij mobiele pushes leest OneUptime ook het afleverbewijs van Expo, ongeveer 15 minuten na elke push: een push die het apparaat nooit heeft bereikt, staat dan als niet afgeleverd in het pushlog en, bij een dienstmelding, op de tijdlijn van de dienst.

## Een testpush versturen

Een hoofdbeheerder kan push aan de kant van de server controleren: **Testpush versturen**, in **Admin Dashboard > Instellingen > Pushmeldingen**, stuurt een testpush naar de telefoons en browsers die die beheerder heeft geregistreerd, en naar niemand anders. Kan er niets uit, dan zegt het waarom: push staat uit, er is niets geregistreerd, of de server heeft geen VAPID-sleutels voor een browser.

## Push uitzetten voor de hele server

Als er niets via Expo, de push-relay of de pushdienst van een browser uw netwerk mag verlaten, kan een hoofdbeheerder push uitzetten in **Admin Dashboard > Instellingen > Pushmeldingen**: zet **Send push notifications** uit en bevestig.

Zolang push uit staat:

- Er wordt niets naar telefoons of browsers gepusht, in geen enkel project. Dat geldt ook voor telefoons die hun meldingen via [UnifiedPush](#push-zonder-internettoegang-met-unifiedpush) krijgen.
- Er kan geen apparaat worden geregistreerd. Het tabblad **Pushmeldingen** onder **Gebruikersinstellingen > Meldingsmethoden** meldt iedereen dat push uit staat, en "Hoe ik bereikbaar ben" biedt geen pushapparaten aan.
- Een melding via een pushregel wordt niet verstuurd. In het bereikbaarheidslogboek van de persoon staat `Push notification not sent: Push notifications are turned off on this server.`
- Gereedheid telt pushapparaten als onbruikbaar, en de terugval slaat ze over. Wie als enige geverifieerde methode een pushapparaat heeft, wordt als onbereikbaar getoond.

Om mensen op hun telefoon te blijven bereiken, voegt u een [aangepast kanaal](/docs/self-hosted/custom-notification-channels) toe voor uw eigen app of gateway. Elke OneUptime-server leest de schakelaar binnen 10 seconden na een wijziging opnieuw. Wanneer push weer aan gaat, worden apparaten opnieuw geregistreerd vanuit de mobiele app bij de volgende start, of vanuit de browser. De aangepaste kanalen van de Enterprise Edition ondersteunen zowel HTTP-webhooks als rechtstreeks [MQTT-brokers](/docs/self-hosted/custom-notification-channels#mqtt-broker-als-transport), om pushes zonder internettoegang op mobiele apparaten af te leveren.

## Kritieke dienstmeldingen (stille modus doorbreken)

Standaard volgt een pushmelding het toestel: een telefoon op stil blijft stil, en Niet storen houdt de melding tegen. Voor iemand die dienst heeft, is dat om 3 uur 's nachts de verkeerde standaard, dus biedt de mobiele app een instelling per apparaat – **Settings > Notifications > Critical On-Call Alerts** – waarmee *alleen dienstmeldingen* door beide heen geluid maken.

Het bereik is bewust smal. Alleen meldingen die een meldingsregel voor de dienst maakt, komen in aanmerking. Abonnementen van eigenaren, berichten over geplaatste notities, statuswijzigingen en monitormeldingen worden nooit opgeschaald, wat deze instelling ook zegt.

```mermaid title="Wanneer een dienstmelding door de stille modus heen klinkt"
flowchart TB
    Page["Een dienstmelding"]
    Rule{"Staat de bereikbaarheidsregel<br/>op ‘Kritieke waarschuwing’?"}
    Device{"Critical On-Call Alerts<br/>aan voor dit apparaat?"}
    OS{"Staat het systeem van de telefoon<br/>kritieke meldingen toe?"}
    Loud["Speelt een geluid ondanks<br/>stille modus en Niet storen"]
    Quiet["Stil afgeleverd,<br/>zoals elke andere push"]
    Page --> Rule
    Rule -->|"ja"| Device
    Rule -->|"nee"| Quiet
    Device -->|"ja"| OS
    Device -->|"nee"| Quiet
    OS -->|"ja"| Loud
    OS -->|"nee"| Quiet
```

Om de stille modus te doorbreken, moeten vier dingen allemaal waar zijn. Ontbreekt er één, dan wordt de melding toch afgeleverd – alleen stil.

1. **De persoon heeft het voor dat apparaat aangezet.** Per apparaat opgeslagen, standaard uit, in `UserPush.isCriticalAlertEnabled`. De telefoon en de tablet van iemand zijn afzonderlijke keuzes. Versies van de app nieuwer dan 1.6.0 melden het opnieuw telkens wanneer ze worden geopend, als uit zolang de instellingen van de telefoon zelf geen kritieke meldingen toestaan, zodat de apparatenlijst toont wat de telefoon echt zal doen.
2. **De bereikbaarheidsregel die de melding stuurde, vraagt erom.** Onder **Gebruikersinstellingen > Hoe ik bereikbaar ben** staat elke regel die een telefoon waarschuwt op ‘Kritieke waarschuwing’, de standaard, of op ‘Normaal’, dat de geluidsinstellingen van de telefoon volgt – zo kan iemand gewekt worden voor een kritiek incident en stil gewaarschuwd voor een klein incident. Per regel opgeslagen in `UserNotificationRule.pushNotificationLevel`.
3. **De server markeert de melding als kritiek.** Hij stuurt de kritieke geluidspayload van APNs plus `interruptionLevel: critical` voor iOS, en richt zich voor Android op een kritiek meldingskanaal: `oncall_critical`, of het eigen kanaal van het gekozen alarm (zie [Het alarmgeluid kiezen](#het-alarmgeluid-kiezen)).
4. **Het besturingssysteem staat het toe**, en daar verschillen de twee platforms.

:::tabs
@tab iOS
Kritieke meldingen op iOS vereisen de entitlement `com.apple.developer.usernotifications.critical-alerts`, die Apple per ontwikkelaarsaccount op aanvraag verleent aan apps die mensen over dringende gebeurtenissen informeren. Vraag hem aan via [het aanvraagformulier voor Critical Alerts van Apple](https://developer.apple.com/contact/request/notifications-critical-alerts-entitlement/).

De officiële app **OneUptime On-Call** in de App Store heeft de entitlement vanaf **versie 1.5.0**. Eerdere versies hebben hem niet, en iOS biedt ze nooit kritieke meldingen aan; werk de app dus bij voordat u de instelling aanzet.

Als u de app zelf bouwt, is de entitlement optioneel. Een provisioningprofiel kan geen entitlement dragen die het team niet is verleend, en een build die er een declareert die hij niet kan dragen, **kan niet worden ondertekend**. Alleen het profiel `production` in `packages/MobileApp/eas.json` zet hem aan, omdat Apple hem heeft verleend aan het team dat de officiële app publiceert. Een fork die met een eigen Apple-team ondertekent, moet die `env`-regel verwijderen tot Apple de entitlement ook aan dat team verleent. Zet hem daarna aan bij het bouwen:

```bash
EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT=true npx expo prebuild
```

of voeg `EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT: "true"` toe aan het `env`-blok van het buildprofiel in `packages/MobileApp/eas.json`.

Zet op het apparaat **Settings > Notifications > Critical On-Call Alerts** in de app aan, en sta kritieke meldingen toe wanneer iOS erom vraagt. iOS voegt pas een schakelaar **Critical Alerts** voor de app toe onder **Settings > Notifications > OneUptime On-Call** in de iOS-instellingen nadat de app om de toestemming heeft gevraagd, dus die schakelaar is er niet voordat u de instelling in de app aanzet. Als u de vraag weigert, kunt u kritieke meldingen later toestaan met die schakelaar in de iOS-instellingen.

Bij een build zonder de entitlement toont iOS geen vraag en geen schakelaar, en zegt het instellingenscherm van de app dat deze versie van de app geen kritieke meldingen kan ontvangen. Het stuurt de persoon niet op zoek naar een schakelaar die iOS niet toont.
@tab Android
Android kent geen goedkeuringsstap van de leverancier, maar het omzeilen van Niet storen verleent de gebruiker op een systeemscherm in plaats van via een vraag in de app. Wanneer iemand de instelling aanzet, opent de app voor diegene **Settings > Notifications > Do Not Disturb access** en controleert opnieuw bij terugkomst.

In versies na 1.8.0 speelt de app een kritieke melding af als een **wekker**, op het wekkervolume van de telefoon. Of die te horen is, hangt af van hoe de telefoon is stilgezet:

| De telefoon staat op | De meeste Android-telefoons | Samsung-telefoons |
| --- | --- | --- |
| Niet storen, of een modus die het aanzet | Klinkt | Klinkt, als de telefoon op Geluid staat |
| Trillen of Stil | Klinkt | Blijft stil |
| Niet storen dat ook wekkers dempt | Blijft mogelijk stil | Blijft mogelijk stil |

- **Samsung**: op Trillen en op Stil speelt de telefoon helemaal geen meldingsgeluid af, dus er klinkt geen enkele oproep. Laat hem voor een rustige nacht op Geluid staan en zet Niet storen aan, of een modus zoals Slapen.
- **Niet storen** laat wekkers door, tenzij iemand ze daarin heeft uitgezet. Waar ze uit staan, klinkt een kritieke melding toch met de hierboven beschreven toegang, zolang de telefoon op Geluid staat en de modus geen eigen lijst met toegestane apps heeft.

Het instellingenscherm van de app zegt wanneer iets op de telefoon een oproep stil zou houden, en wat u eraan doet. Tot en met versie 1.8.0 klinkt een kritieke melding alleen door Niet storen heen, en blijft die op Trillen en op Stil op elke telefoon stil.

De server hoeft hiervoor niet te worden bijgewerkt. Die noemt net als voorheen het meldingskanaal `oncall_critical`, of dat van het gekozen alarm, en de app speelt de melding af op het wekkerkanaal dat ze daarvoor bijhoudt. Android bevriest het geluid van een kanaal wanneer het kanaal voor het eerst wordt aangemaakt, dus de update brengt nieuwe kanalen mee en behoudt het belang, de trilling en het geluid die iemand voor de oude had gekozen.
:::

Om te controleren of het werkt, stuurt u vanuit **Gebruikersinstellingen > Meldingsmethoden > Pushmeldingen** een testmelding naar het apparaat. Wanneer het apparaat kritieke meldingen heeft ingeschakeld, wordt ook de test als kritieke melding verstuurd – zet de telefoon dus eerst stil, zoals hij 's nachts staat, dan hoort u of een echte melding u zou bereiken. Dezelfde lijst toont of elk apparaat kritieke meldingen aan heeft en, voor een telefoon waarbij dat niet zo is, hoe u ze aanzet.

### Het alarmgeluid kiezen

Een kritieke melding speelt het eigen geluid van de telefoon voor kritieke meldingen af, tenzij de persoon een ander kiest. In de app biedt **Settings > Notifications > Alarm Sound**, zichtbaar zodra Critical On-Call Alerts aan staat, vijf luidere alarmen die gemaakt zijn om mensen te wekken: Klaxon, Siren, Digital alarm, Smoke alarm en Rising alarm, dat zacht begint en steeds harder wordt. Elk ervan kan worden afgespeeld voordat het wordt gekozen. De keuze hoort bij het apparaat en wordt opgeslagen in `UserPush.criticalAlertSound`, en ook de testmelding speelt hem af.

- **iOS**: de melding noemt het geluid, en iOS speelt het vanuit de app af door de stille modus heen, op het volume dat op hetzelfde scherm is gekozen: 25%, 50%, 75% of 100%, de standaard. Het volume wordt opgeslagen in `UserPush.criticalAlertVolume`.
- **Android**: elk alarm heeft een eigen meldingskanaal, omdat Android het geluid van een kanaal vastlegt wanneer het kanaal wordt aangemaakt. De server noemt het kanaal van het gekozen alarm (`oncall_critical_klaxon`, `oncall_critical_siren` enzovoort), en de melding klinkt op het wekkervolume van de telefoon.

Een apparaat houdt het systeemgeluid tot er een versie van de app op draait die de keuze biedt, zodat een oudere app nooit een alarm krijgt dat hij niet heeft.

Op Android laat **Ring Until Answered** onder Alarm Sound, in versies na 1.8.0, een kritieke oproep klinken tot de persoon hem opent of wegveegt, maximaal 10 minuten. Het staat uit tot de persoon het aanzet, en de keuze blijft op de telefoon: de server verstuurt de oproep zoals voorheen. iOS speelt het geluid van een oproep één keer af.

### Een melding herhalen tot bevestiging

Een pushregel kan zijn melding opnieuw sturen tot iemand die bevestigt. Stel **Herhalen tot bevestiging** in onder **Gebruikersinstellingen > Hoe ik bereikbaar ben** wanneer u een pushregel toevoegt, of wijzig het later in de rij van de regel: elke minuut, of elke 2, 3, 5, 10, 15 of 30 minuten. De melding wordt met die tussenpoos opnieuw verstuurd, maximaal 10 keer extra, en stopt zodra het incident, de waarschuwing of de episode is bevestigd. Een oproep die na een bevestiging doorgaat, zoals een nieuwe oproep, herhaalt tot iemand die hij opriep antwoordt of het incident, de waarschuwing of de episode is opgelost: [Als meerdere beleidsregels oproepen](/docs/on-call/policies#als-meerdere-beleidsregels-oproepen) noemt ze. Per regel opgeslagen in `UserNotificationRule.repeatEveryMinutes`, waarbij 0, de standaard, de melding één keer stuurt.

## Problemen oplossen

### Pushmeldingen komen niet aan

- Zorg dat de mobiele app is gebouwd met EAS Build (Expo Go ondersteunt geen pushmeldingen)
- Controleer of het apparaat is geregistreerd in de tabel `UserPush` van uw database
- Controleer de serverlogs van OneUptime op fouten van de Expo Push API
- Bevestig dat het apparaat een actieve internetverbinding heeft en meldingen mag ontvangen
- Controleer **Gebruikersinstellingen > Meldingsmethoden > Pushmeldingen**: een apparaat gemarkeerd als **Ontvangt geen meldingen** ontvangt ze niet meer en moet opnieuw worden geregistreerd (zie hieronder)

### Geen schakelaar voor Critical Alerts in de iOS-instellingen

- Werk OneUptime On-Call bij via de App Store. Versies vóór 1.5.0 zijn gebouwd zonder de entitlement voor kritieke meldingen van Apple, en iOS toont voor die versies helemaal geen schakelaar Critical Alerts
- Zet **Settings > Notifications > Critical On-Call Alerts** in de app aan. iOS voegt de schakelaar pas aan zijn eigen instellingen toe nadat de app om de toestemming heeft gevraagd, en de app vraagt erom wanneer deze instelling wordt aangezet
- Meldingsregels voor de dienst of pushapparaten verwijderen en opnieuw toevoegen verandert hier niets aan. De instelling hoort bij de app op het apparaat, niet bij een regel

### Kritieke meldingen doorbreken de stille modus niet

- Controleer of de schakelaar aan staat voor **dat** apparaat – de instelling geldt per apparaat, en een herinstallatie of een nieuwe telefoon die vanaf nul is ingericht, maakt een nieuwe apparaatregistratie aan (een telefoon die uit een back-up van de oude is ingericht, neemt de registratie van de oude telefoon over zodra die geen meldingen meer ontvangt, met de instelling die de app had)
- Controleer de bereikbaarheidsregel voor die ernst onder **Gebruikersinstellingen > Hoe ik bereikbaar ben**: een pushregel op ‘Normaal’ volgt de geluidsinstellingen van de telefoon, wat de schakelaar van het apparaat ook zegt
- **iOS**: controleer of de build de entitlement voor kritieke meldingen van Apple draagt (zie hierboven), en of Critical Alerts is toegestaan onder iOS Settings > Notifications > OneUptime On-Call
- **Android**: werk OneUptime On-Call bij. Tot en met versie 1.8.0 blijft een kritieke melding stil op een telefoon die op trillen of stil staat, wat de instellingen van de app ook zijn
- **Samsung**: laat de telefoon op Geluid staan. Op Trillen en op Stil speelt hij helemaal geen meldingsgeluid af, wat de instellingen van de app ook zijn; Niet storen, of een modus zoals Slapen, houdt de nacht rustig en laat oproepen klinken
- **Android**: controleer of de app toegang tot Niet storen heeft onder Settings > Notifications > Do Not Disturb access, en of wekkers zijn toegestaan in Niet storen en in elke modus die het aanzet
- **Android**: als u een alarmgeluid hebt gekozen, moet ook het eigen meldingskanaal van dat geluid Niet storen mogen doorbreken; het scherm Alarm Sound van de app zegt wanneer dat niet zo is
- Het instellingenscherm zegt welke hiervan ontbreekt; het leest de huidige status terug van het besturingssysteem in plaats van te vertrouwen op wat de app het laatst heeft gevraagd, en vertelt de server wat het aantreft

### Pushes gemarkeerd als "niet afgeleverd"

Dat Expo een push accepteert, betekent niet dat hij het apparaat heeft bereikt: Apple of Google kunnen hem nog weigeren. OneUptime leest het afleverbewijs van elke mobiele push ongeveer 15 minuten na het versturen, via de push-relay wanneer `EXPO_ACCESS_TOKEN` niet is ingesteld. Meldt het bewijs een fout, dan veranderen het pushlog en de tijdlijn van de dienst van de melding van verstuurd in **Push notification not delivered**, met de foutcode van Expo:

- `DeviceNotRegistered`: de mobiele app is van het apparaat verwijderd, of het pushtoken is niet meer geldig. Zie de volgende sectie.
- `MessageRateExceeded`: er zijn in korte tijd te veel meldingen naar het apparaat gestuurd. Latere pushes ernaar worden gewoon verstuurd.
- `MessageTooBig`: de melding was groter dan pushdiensten accepteren. OneUptime kort meldingen in zodat ze passen, dus dit zou niet moeten gebeuren; meld het als het toch gebeurt.
- `InvalidCredentials` of `MismatchSenderId`: de pushinloggegevens van het Expo-project dat de push verstuurde, zijn niet geldig. Met `EXPO_ACCESS_TOKEN` controleert u de pushinloggegevens van uw Expo-project; met de standaardrelay neemt u contact op met de support van OneUptime. Elke push naar dat soort telefoon mislukt dan, dus zegt het Admin Dashboard ook dat push mislukt.

Wanneer Expo een push direct weigert, geeft het pushlog de reden meteen. Via de push-relay werkt dat ook: de relay geeft de foutcode van Expo door in plaats van met een serverfout te antwoorden.

### "DeviceNotRegistered"-fouten in de logs

Expo meldt `DeviceNotRegistered` wanneer de mobiele app van het apparaat is verwijderd of het pushtoken van het apparaat niet meer geldig is. Meestal staat dat in het afleverbewijs van een push, dat OneUptime ongeveer 15 minuten na de push leest, en soms weigert Expo de push direct. In beide gevallen stopt OneUptime met versturen naar dat apparaat. Het wordt gemarkeerd als niet meer ontvangend in plaats van verwijderd, dus de meldingsregels blijven, en het pushlog en de tijdlijn van de dienst van de melding die niet aankwam, zeggen waarom. **Gebruikersinstellingen > Meldingsmethoden > Pushmeldingen** toont het als **Ontvangt geen meldingen**. De andere apparaten en meldingsmethoden van de eigenaar worden nog steeds gewaarschuwd.

Om het apparaat terug te halen, opent u er de mobiele app op terwijl u bent aangemeld. De app registreert zich opnieuw, wat zijn pushtoken bij Expo vernieuwt, en het apparaat ontvangt weer meldingen met zijn regels. Is de app verwijderd, installeer hem dan opnieuw en meld u aan. Een bewijs voor een push die is verstuurd voordat de app zich opnieuw registreerde, markeert het apparaat niet. Wanneer een actuele mobiele app op een nieuwe telefoon wordt ingericht uit een back-up van de oude, geeft hij OneUptime het pushtoken door dat hij eerder had; ontvangt het apparaat van de oude telefoon geen meldingen meer, dan neemt de nieuwe telefoon het met zijn regels over.

Via de push-relay (geen `EXPO_ACCESS_TOKEN`) werkt dit hetzelfde: de relay meldt `DeviceNotRegistered` wanneer hij een push verstuurt, en leest de afleverbewijzen waar uw instantie naar vraagt.

Helpt niets hiervan, neem dan contact met ons op via [hello@oneuptime.com](mailto:hello@oneuptime.com) met de fouten uit uw OneUptime-logs.

### Het Admin Dashboard zegt dat push mislukt

Het Admin Dashboard zegt dat push mislukt als de eigen pushmeldingen van de server niet meer worden verstuurd: de push-relay, Expo Push of Web Push weigerde ze, of was niet bereikbaar. Het zegt dat ook wanneer een afleverbewijs zegt dat Apple of Google de pushinloggegevens weigerde, ook al blijft Expo de pushes aannemen. Het zegt sinds wanneer, en wat er werd geantwoord of wat u moet doen. Een push die één apparaat weigerde, zoals een naar een verwijderde app, telt niet mee. Zodra er weer een push wordt verstuurd, staat push weer als werkend; na geweigerde inloggegevens pas wanneer een afleverbewijs zegt dat een push naar dat soort telefoon, iPhone of Android, is afgeleverd, ongeveer 15 minuten nadat hij werd verstuurd. Verstuur een testpush om het te controleren.

## Push zonder internettoegang met UnifiedPush

Web Push in de browser (VAPID) loopt nog steeds via de pushservers van de browserleveranciers in de cloud (`fcm.googleapis.com`, `push.services.mozilla.com`, `web.push.apple.com` en `notify.windows.com`), en werkt dus niet zonder internettoegang.

Een Android-telefoon zonder Google Play Services, of in een netwerk zonder weg naar het internet, kan zijn meldingen via [UnifiedPush](https://unifiedpush.org) krijgen. Een push-app op de telefoon, zoals [ntfy](https://docs.ntfy.sh), doet het werk van de pushdienst van Google: hij blijft verbonden met een pushserver die u zelf draait, en OneUptime stuurt de meldingen naar die server. De telefoon heeft een versie van OneUptime On-Call nodig die nieuwer is dan 1.8.0.

:::steps
1. Draai een pushserver, bijvoorbeeld een zelf gehoste `ntfy`, die OneUptime en de telefoons kunnen bereiken. Noem uw OneUptime-server in `visitor-request-limit-exempt-hosts`, zodat de pushserver veel meldingen tegelijk aanneemt.
2. Is de toegang tot uw `ntfy`-server beperkt, laat dan iedereen schrijven naar de onderwerpen die hij voor UnifiedPush gebruikt: `ntfy access '*' 'up*' write-only`. Voeg voor de telefoons een gebruiker toe die ze kan lezen: `ntfy user add phones` en `ntfy access phones 'up*' read-only`.
3. Heeft de pushserver een privéadres, sta OneUptime dan toe ernaar te sturen: `webhooks.allowPrivateNetwork: true` in Helm of `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` in Docker Compose. Is zijn certificaat ondertekend door uw eigen certificaatautoriteit, stel dan ook `ssl.trustedCaBundle` of `TRUSTED_CA_CERTIFICATES_FILE` in.
4. Installeer op elke telefoon de app `ntfy` en open hem één keer. Maak uw server in de instellingen van de app de standaardserver, en voeg daar de gebruiker toe als de toegang beperkt is. Zet batterijoptimalisatie voor de app uit.
5. Installeer OneUptime On-Call, meld u aan en sta meldingen toe. Op een telefoon zonder de pushdienst van Google registreert de app zich vanzelf bij de push-app. Een telefoon die de pushdienst van Google wel heeft maar niet kan bereiken, heeft de app nodig die zonder Google is gebouwd: `EXPO_ANDROID_DEGOOGLED=true`, zie `packages/MobileApp/RELEASING.md`.
6. Sluit de app en stuur de telefoon een test met **Testmelding**, onder **Gebruikersinstellingen > Meldingsmethoden > Pushmeldingen**.
:::

Meldingen zien eruit en klinken zoals via Google, met kritieke meldingen en met knoppen om te bevestigen en te escaleren. Een OneUptime-server tot en met 19.0.0 stuurt ze als gewone meldingen, zonder de knoppen. Na een herstart krijgt een telefoon pas weer meldingen als hij één keer is ontgrendeld.

Elke melding is versleuteld voor de telefoon waar hij naartoe gaat (RFC 8291, `aes128gcm`), dus de pushserver en de push-app kunnen hem niet lezen. OneUptime stuurt geen VAPID-sleutel, en een pushserver die er een eist, kunt u niet gebruiken.

Antwoordt de pushserver met HTTP `404` of `410`, dan markeert OneUptime het apparaat als een apparaat dat geen meldingen ontvangt en bewaart het de dienstregels ervan. Wordt de push-app verwijderd of beëindigt hij de registratie van de telefoon, dan toont de telefoon een melding dat oproepen hem niet meer bereiken en wat er moet gebeuren.

Voor omgevingen die cross-platform mobiele runtimes helemaal verbieden, combineert u de [aangepaste meldingskanalen](/docs/self-hosted/custom-notification-channels#mqtt-broker-als-transport) van de Enterprise Edition via MQTT met het [sjabloon Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) in puur Kotlin, of gebruikt u een interne [sms- en belgateway](/docs/self-hosted/sms-and-call-gateway).

## Volgende stappen

:::cards
- [Mobiele apps](/docs/mobile-desktop-apps/index): Installeer de app OneUptime On-Call en meld u aan.
- [Problemen met de mobiele app oplossen](/docs/mobile-desktop-apps/faq-troubleshooting): Los aanmeld- en meldingsproblemen op de telefoon op.
- [Escalatieregels](/docs/on-call/escalation-rules): Bepaal wie wordt gewaarschuwd, en wanneer.
- [Toegang tot privénetwerk](/docs/self-hosted/private-network-access): Wat uw server in uw eigen netwerk mag bereiken.
- [Metrics voor de bezorging van meldingen](/docs/self-hosted/notification-delivery-metrics): De pushmeldingen tellen die Apple en Google aannemen, en de meldingen die ze weigeren.
:::
