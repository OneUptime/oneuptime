# Push-aviseringar

OneUptime larmar personer i telefonen via mobilappen **OneUptime On-Call**, och i webbläsaren via Web Push. Mobila pushar går via **Expo Push**: en egeninstallerad instans skickar dem som standard via OneUptimes push-relä, så den behöver utgående nätverksåtkomst till reläet och inga egna inloggningsuppgifter för Expo, Apple eller Google.

:::cards
- [Välj hur pushar skickas](#egeninstallerad-konfiguration): Push-reläet, eller din egen åtkomsttoken för Expo.
- [Öppna brandväggen](#nätverksåtkomst): De adresser som din server och dina personers enheter når.
- [Ring igenom tyst läge](#kritiska-jourlarm-åsidosätter-tyst-läge): Låt jourlarm höras på en telefon som är ljudlös.
- [Åtgärda pushar som aldrig kommer fram](#felsökning): Vad vart och ett av Expos fel betyder.
- [Stäng av push](#stänga-av-push-för-hela-servern): Skicka ingenting via Expo, reläet eller webbläsare.
- [Larma telefoner utan Google](#air-gapped-push-med-unifiedpush): Via en push-app som ntfy, i ditt eget nätverk.
:::

## Så fungerar det

```mermaid title="Så når en push en telefon eller en webbläsare"
flowchart TB
    Server["Din OneUptime-<br/>server"]
    Relay["OneUptimes<br/>push-relä"]
    Expo["Expo Push"]
    APNs["Apple APNs"]
    FCM["Google FCM"]
    Phone["Appen OneUptime<br/>On-Call"]
    PushService["Webbläsarens<br/>push-tjänst"]
    Browser["Webbläsare"]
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

OneUptimes mobilapp registrerar en Expo Push-token hos backend. Backend skickar aviseringar via OneUptimes push-relä, eller direkt till Expo när `EXPO_ACCESS_TOKEN` är konfigurerad. Expo vidarebefordrar meddelandena till Apple APNs eller Google FCM för leverans till enheten.

Web Push-aviseringar använder fortfarande VAPID-nycklar och Web Push-protokollet.

## Egeninstallerad konfiguration

Med den officiella mobilappen och standardreläet behöver servern inga inloggningsuppgifter för Expo. För direkt leverans via Expo konfigurerar du `EXPO_ACCESS_TOKEN` med inloggningsuppgifter som passar din apps Expo-projekt. Web Push kräver ett VAPID-nyckelpar, och OneUptime skapar ett eget.

| Variabel | Helm-värde | Standard | Vad den gör |
| --- | --- | --- | --- |
| `PUSH_NOTIFICATION_RELAY_URL` | `pushNotification.relayUrl` | `https://oneuptime.com/api/notification/push-relay/send` | Vart mobila pushar går så länge `EXPO_ACCESS_TOKEN` inte är satt. |
| `EXPO_ACCESS_TOKEN` | `expo.accessToken` | Tom | Skickar mobila pushar direkt till Expo, med ditt Expo-projekts token. |
| `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED` | `pushNotification.relayServerEnabled` | Tom | Vidarebefordrar mobila pushar åt andra OneUptime-servrar, med den här serverns `EXPO_ACCESS_TOKEN`. Tom betyder av, om inte `BILLING_ENABLED` är `true`. |
| `VAPID_PUBLIC_KEY` | `vapid.publicKey` | Tom | Den publika halvan av nyckelparet som webbläsare prenumererar med. |
| `VAPID_PRIVATE_KEY` | `vapid.privateKey` | Tom | Den privata halvan, som signerar varje Web Push. |
| `VAPID_SUBJECT` | `vapid.subject` | Tom | En kontaktadress där webbläsarnas push-tjänster kan nå dig: en `https://`-adress, eller `mailto:` och en e-postadress. Tom betyder `https://` och din `HOST`. |

Så länge båda nycklarna är tomma skapar OneUptime nyckelparet själv: `npm start` skriver ett i `config.env`, och överallt annars, som på Kubernetes, skapar OneUptime ett vid sin första start och sparar det i sin databas, med den privata nyckeln krypterad. Vill du använda ett eget nyckelpar anger du båda nycklarna. Behåll nyckelparet: webbläsare som prenumererade med ett nyckelpar slutar ta emot pushar när det ändras.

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

:::details Förvara den privata nyckeln i en Secret
`vapid.privateKey` håller den privata nyckeln i releasens värden, som Helm lagrar med varje revision. För att hålla den utanför dem lägger du den i en Kubernetes-Secret i OneUptimes namespace, under `privateKey`, och anger i stället den Secret som innehåller nyckeln:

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

Sätt `vapid.privateKey` eller `vapid.existingSecret.name`, inte båda: chartet nekar de två tillsammans. Om din Secret har den privata nyckeln under en annan nyckel anger du den nyckeln i `vapid.existingSecret.privateKeyKey`. Den publika nyckeln stannar i `vapid.publicKey`: varje webbläsare får den.
:::
:::

## Nätverksåtkomst

| Riktning | Mål | Protokoll / port | När det krävs |
| --- | --- | --- | --- |
| OneUptime → standardpush-relä | `https://oneuptime.com/api/notification/push-relay/send`, `https://oneuptime.com/api/notification/push-relay/receipts` | HTTPS / TCP 443 | Mobil push när `EXPO_ACCESS_TOKEN` inte är satt. |
| OneUptime → Expo | `https://exp.host/--/api/v2/push/send`, `https://exp.host/--/api/v2/push/getReceipts` | HTTPS / TCP 443 | Direkt mobil push när `EXPO_ACCESS_TOKEN` är satt. |
| OneUptime → webbläsarens push-tjänst | HTTPS-slutpunkten som lagras i webbläsarens push-prenumeration | HTTPS / normalt TCP 443 | Web Push. |
| Mobilapp eller webbläsare → OneUptime | Ditt värdnamn för OneUptime | HTTPS / TCP 443 | Logga in, registrera enheten och öppna aviseringslänkar. |
| OneUptime och telefonerna → din push-server för UnifiedPush | Adressen till push-servern du driver | HTTPS eller HTTP / push-serverns port | Push till Android-telefoner via UnifiedPush. |

Om du ändrar `PUSH_NOTIFICATION_RELAY_URL` tillåter du dess målvärdnamn och den konfigurerade porten. Ett eget relä måste implementera OneUptimes relä-API. Dessa standardvärden och växlingen mellan relä och direkt leverans definieras i [OneUptimes konfiguration](https://github.com/OneUptime/oneuptime/blob/main/config.example.env) och [push-tjänsten](https://github.com/OneUptime/oneuptime/blob/main/rust/crates/ou-notifications/src/push_support.rs). Direkta Expo-begäranden använder den slutpunkt som dokumenteras i [Expos guide för att skicka](https://docs.expo.dev/push-notifications/sending-notifications/). OneUptime läser leveranskvitton från reläet på samma adress, med `/receipts` i stället för `/send`. Ett relä utan den routen levererar fortfarande pushar; en enhet vars app har tagits bort upptäcks då först när en senare push till den avvisas.

En egeninstallerad OneUptime-server vidarebefordrar pushar åt andra servrar bara med `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED=true` och en egen `EXPO_ACCESS_TOKEN`; utan inställningen svarar den 404 på den adressen. Slå bara på den på servern som dina andra OneUptime-servrar skickar genom, och låt bara de servrarna nå den adressen.

För Web Push tillåter du de faktiska värdarna för prenumerationsslutpunkterna för de webbläsare ditt team använder. OneUptime accepterar `fcm.googleapis.com`, `android.googleapis.com`, `jmt17.google.com`, `push.services.mozilla.com`, `notify.windows.com` och `push.apple.com`, inklusive deras underdomäner. Typiska exempel är `updates.push.services.mozilla.com` och `web.push.apple.com`. [Webbläsarens push-prenumeration](https://developer.mozilla.org/en-US/docs/Web/API/PushSubscription) anger målet; att bara tillåta Expo eller OneUptimes relä möjliggör inte Web Push.

Tillåt DNS-uppslag och utgående TLS från den OneUptime-process som skickar aviseringar. Dess förtroendearkiv måste validera målets certifikat, och proxyservrar måste släppa igenom API-begäranden utan interaktiv autentisering. Push-leverantörer anropar ingen webhook på din OneUptime-server, så servern kan förbli privat när användarnas enheter når den via VPN eller en annan privat anslutning. En server utan åtkomst till sitt relä eller till externa push-tjänster kan inte leverera dessa aviseringar.

Enheternas anslutning är ett separat krav. iOS-enheter behöver åtkomst till APNs, vanligtvis TCP 5223 med TCP 443 som reserv; se [Apples aktuella nätverkskrav](https://support.apple.com/en-us/102266) för målintervall. Android-enheter behöver åtkomst till FCM på TCP 5228–5230 och 443; använd [Googles aktuella vägledning om värdar och brandväggar](https://firebase.google.com/docs/cloud-messaging/network-configuration). Dessa enhetsportar behöver inte öppnas inkommande på OneUptime, och serverns mobila flöde använder reläet eller Expo i stället för att ansluta direkt till APNs/FCM.

:::steps
1. Kontrollera DNS och HTTPS från den container eller pod som skickar aviseringar till målet för ditt leveranssätt: reläet, Expo eller en webbläsares push-tjänst.
2. Skicka ett test från **Användarinställningar > Aviseringsmetoder > Push-aviseringar** med **Testavisering**, och bekräfta att det kommer fram till en registrerad enhet. Testa varje webbläsare separat för Web Push.
3. Kontrollera fel från reläet, Expo eller Web Push i OneUptimes loggar; en lyckad inskickning till API:et bekräftar inte i sig leverans till enheten.
:::

För mobila pushar läser OneUptime också Expos leveranskvitto ungefär 15 minuter efter varje push: en push som aldrig nådde enheten visas då som inte levererad i push-loggen och, för ett jourlarm, på jourtidslinjen.

## Skicka en test-push

En huvudadministratör kan kontrollera push från serverns sida: **Skicka test-push** under **Admin Dashboard > Inställningar > Push-aviseringar** skickar en test-push till de telefoner och webbläsare hen har registrerat, och till ingen annan. När inget kan skickas säger den varför: push är avstängt, inget är registrerat eller servern saknar VAPID-nycklar för en webbläsare.

## Stänga av push för hela servern

Om ingenting får lämna ditt nätverk via Expo, push-reläet eller en webbläsares push-tjänst, kan en huvudadministratör stänga av push under **Admin Dashboard > Inställningar > Push-aviseringar**: stäng av **Send push notifications** och bekräfta.

Så länge push är avstängt:

- Ingenting pushas till telefoner eller webbläsare, i något projekt. Det gäller även telefoner som får sina larm via [UnifiedPush](#air-gapped-push-med-unifiedpush).
- Ingen enhet kan registreras. Fliken **Push-aviseringar** under **Användarinställningar > Aviseringsmetoder** visar för varje person att push är avstängt, och ”Så når man mig” erbjuder inga push-enheter.
- Ett larm via en push-regel skickas inte. Personens jourlogg säger `Push notification not sent: Push notifications are turned off on this server.`
- Beredskapen räknar push-enheter som oanvändbara, och reservlösningen hoppar över dem. Den vars enda verifierade metod är en push-enhet visas som onåbar.

För att fortsätta nå personer i telefonen lägger du till en [anpassad kanal](/docs/self-hosted/custom-notification-channels) för din egen app eller gateway. Varje OneUptime-server läser reglaget igen inom 10 sekunder efter en ändring. När push slås på igen registreras enheterna igen från mobilappen nästa gång den startar, eller från webbläsaren. Anpassade kanaler i Enterprise Edition har inbyggt stöd för både HTTP-webhooks och [MQTT-mäklare](/docs/self-hosted/custom-notification-channels#transport-via-mqtt-mäklare) för air-gapped leverans av mobila pushar.

## Kritiska jourlarm (åsidosätter tyst läge)

Som standard rättar sig en push-avisering efter telefonen: en telefon på ljudlöst förblir tyst, och Stör ej håller tillbaka aviseringen. För den som har jour är det fel standard klockan tre på natten, så mobilappen erbjuder en inställning per enhet – **Settings > Notifications > Critical On-Call Alerts** – som låter *bara jourlarm* spela ett ljud genom båda.

Omfattningen är medvetet snäv. Bara larm som en aviseringsregel för jour skapar kan komma i fråga. Ägarprenumerationer, meddelanden om publicerade anteckningar, uppdateringar om tillståndsändringar och monitoraviseringar eskaleras aldrig, oavsett vad den här inställningen säger.

```mermaid title="När ett jourlarm ringer igenom tyst läge"
flowchart TB
    Page["Ett jourlarm"]
    Rule{"Står dess jourregel<br/>på ”Kritiskt larm”?"}
    Device{"Critical On-Call Alerts<br/>på för den här enheten?"}
    OS{"Tillåter telefonens system<br/>kritiska larm?"}
    Loud["Spelar ett ljud trots<br/>tyst läge och Stör ej"]
    Quiet["Levereras tyst,<br/>som alla andra pushar"]
    Page --> Rule
    Rule -->|"ja"| Device
    Rule -->|"nej"| Quiet
    Device -->|"ja"| OS
    Device -->|"nej"| Quiet
    OS -->|"ja"| Loud
    OS -->|"nej"| Quiet
```

Fyra saker måste alla stämma för att ett larm ska åsidosätta tyst läge. Saknas någon av dem levereras larmet ändå – bara tyst.

1. **Personen har slagit på det för den enheten.** Lagras per enhet, av som standard, i `UserPush.isCriticalAlertEnabled`. En persons telefon och surfplatta är separata beslut. Versioner av appen nyare än 1.6.0 rapporterar det igen varje gång de öppnas, som avstängt så länge telefonens egna inställningar inte tillåter kritiska larm, så att enhetslistan visar vad telefonen verkligen kommer att göra.
2. **Jourregeln som skickade larmet ber om det.** Under **Användarinställningar > Så når man mig** står varje regel som aviserar en telefon på ”Kritiskt larm”, som är standard, eller på ”Normal”, som följer telefonens ljudinställningar – så kan en person väckas av en kritisk incident och aviseras tyst om en mindre. Lagras per regel i `UserNotificationRule.pushNotificationLevel`.
3. **Servern markerar larmet som kritiskt.** Den skickar APNs kritiska ljud-payload plus `interruptionLevel: critical` för iOS, och använder en kritisk aviseringskanal för Android: `oncall_critical`, eller det valda larmets egen kanal (se [Välja larmljud](#välja-larmljud)).
4. **Operativsystemet tillåter det**, och det är här de två plattformarna skiljer sig.

:::tabs
@tab iOS
Kritiska larm på iOS kräver entitlementet `com.apple.developer.usernotifications.critical-alerts`, som Apple efter ansökan beviljar per utvecklarkonto till appar som meddelar personer om brådskande händelser. Ansök om det via [Apples ansökningsformulär för Critical Alerts](https://developer.apple.com/contact/request/notifications-critical-alerts-entitlement/).

Den officiella appen **OneUptime On-Call** i App Store har entitlementet från och med **version 1.5.0**. Tidigare versioner har det inte, och iOS erbjuder dem aldrig kritiska larm, så uppdatera appen innan du slår på inställningen.

Om du bygger appen själv är entitlementet valfritt. En provisioneringsprofil kan inte bära ett entitlement som teamet inte har beviljats, och ett bygge som deklarerar ett som det inte kan bära **går inte att signera**. Bara profilen `production` i `packages/MobileApp/eas.json` slår på det, eftersom Apple har beviljat det till teamet som publicerar den officiella appen. En fork som signerar med sitt eget Apple-team måste ta bort den `env`-posten tills Apple beviljar entitlementet även till det teamet. När det är gjort slår du på det när du bygger:

```bash
EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT=true npx expo prebuild
```

eller lägg till `EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT: "true"` i byggprofilens `env`-block i `packages/MobileApp/eas.json`.

Slå på **Settings > Notifications > Critical On-Call Alerts** i appen på enheten, och tillåt kritiska larm när iOS frågar. iOS lägger till ett reglage **Critical Alerts** för appen under **Settings > Notifications > OneUptime On-Call** i iOS-inställningarna först efter att appen har bett om behörigheten, så det reglaget finns inte innan du slår på inställningen i appen. Om du nekar frågan kan du tillåta kritiska larm senare med det reglaget i iOS-inställningarna.

På ett bygge utan entitlementet visar iOS varken fråga eller reglage, och appens inställningsskärm säger att den här versionen av appen inte kan ta emot kritiska larm. Den skickar inte personen att leta efter ett reglage som iOS inte visar.
@tab Android
Android har inget godkännandesteg hos tillverkaren, men förbikoppling av Stör ej beviljas av användaren på en systemskärm i stället för via en fråga i appen. När en person slår på inställningen öppnar appen **Settings > Notifications > Do Not Disturb access** åt personen och kontrollerar igen när personen kommer tillbaka.

I versioner nyare än 1.8.0 spelar appen upp ett kritiskt larm som ett **alarm**, med telefonens alarmvolym. Om det hörs beror på hur telefonen har tystats:

| Telefonen står på | De flesta Android-telefoner | Samsung-telefoner |
| --- | --- | --- |
| Stör ej, eller ett läge som slår på det | Ringer | Ringer, när telefonen står på Ljud |
| Vibrera eller Tyst | Ringer | Förblir tyst |
| Stör ej som också tystar alarm | Kan förbli tyst | Kan förbli tyst |

- **Samsung**: på Vibrera och på Tyst spelar telefonen inga aviseringsljud alls, så inget larm ringer. För en lugn natt låter du den stå på Ljud och slår på Stör ej, eller ett läge som Sömn.
- **Stör ej** släpper igenom alarm, om inte någon har stängt av dem där. Där de är avstängda ringer ett larm ändå med den åtkomst som beskrivs ovan, så länge telefonen står på Ljud och läget inte har en egen lista över tillåtna appar.

Appens inställningsskärm talar om när något på telefonen skulle hålla ett larm tyst, och vad du gör åt det. Till och med version 1.8.0 ringer ett kritiskt larm bara igenom Stör ej, och förblir tyst på Vibrera och på Tyst på alla telefoner.

Servern behöver inte uppdateras för detta. Den anger aviseringskanalen `oncall_critical`, eller det valda larmets egen, som tidigare, och appen spelar upp larmet på den alarmkanal den har för det. Android fryser en kanals ljud när kanalen skapas första gången, så uppdateringen kommer med nya kanaler och behåller den prioritet, den vibration och det ljud som någon hade valt för de gamla.
:::

För att kontrollera att det fungerar skickar du en testavisering till enheten från **Användarinställningar > Aviseringsmetoder > Push-aviseringar**. När enheten har kritiska larm aktiverade skickas även testet som ett kritiskt larm – så tysta telefonen först, på samma sätt som på natten, så hör du om ett riktigt larm skulle nå dig. Samma lista visar om varje enhet har kritiska larm aktiverade och, för en telefon som inte har det, hur du slår på dem.

### Välja larmljud

Ett kritiskt larm spelar telefonens eget ljud för kritiska larm, om inte personen väljer ett annat. I appen erbjuder **Settings > Notifications > Alarm Sound**, som visas när Critical On-Call Alerts är på, fem kraftigare larm som är gjorda för att väcka: Klaxon, Siren, Digital alarm, Smoke alarm och Rising alarm, som börjar svagt och blir allt starkare. Vart och ett kan spelas upp innan det väljs. Valet hör till enheten och lagras i `UserPush.criticalAlertSound`, och testaviseringen spelar det också.

- **iOS**: larmet anger ljudet, och iOS spelar det från appen genom tyst läge med den volym som valts på samma skärm: 25 %, 50 %, 75 % eller 100 %, som är standard. Volymen lagras i `UserPush.criticalAlertVolume`.
- **Android**: varje larm har en egen aviseringskanal, eftersom Android låser en kanals ljud när kanalen skapas. Servern anger det valda larmets kanal (`oncall_critical_klaxon`, `oncall_critical_siren` och så vidare), och larmet spelas med telefonens alarmvolym.

En enhet behåller systemljudet tills den kör en version av appen som erbjuder valet, så en äldre app får aldrig ett larm som den inte har.

På Android låter **Ring Until Answered** under Alarm Sound, i versioner nyare än 1.8.0, ett kritiskt larm ringa tills personen öppnar eller avfärdar det, i upp till 10 minuter. Det är av tills personen slår på det, och valet stannar på telefonen: servern skickar larmet som förut. iOS spelar ett larms ljud en gång.

### Upprepa ett larm tills det bekräftas

En push-regel kan skicka sitt larm igen tills någon bekräftar det. Under **Användarinställningar > Så når man mig** anger du **Upprepa tills bekräftad** när du lägger till en push-regel, eller ändrar det senare på regelns rad: varje minut, eller med 2, 3, 5, 10, 15 eller 30 minuters mellanrum. Larmet skickas igen med det intervallet, högst 10 gånger till, och slutar så snart incidenten, larmet eller episoden har bekräftats. Ett larm som fortsätter efter en bekräftelse, som ett nytt larm, upprepas tills någon det har larmat svarar eller incidenten, larmet eller episoden är löst: [När flera policyer larmar](/docs/on-call/policies#när-flera-policyer-larmar) räknar upp dem. Lagras per regel i `UserNotificationRule.repeatEveryMinutes`, där 0, som är standard, skickar larmet en gång.

## Felsökning

### Push-aviseringar kommer inte fram

- Se till att mobilappen byggdes med EAS Build (Expo Go stöder inte push-aviseringar)
- Kontrollera att enheten är registrerad i tabellen `UserPush` i din databas
- Kontrollera OneUptimes serverloggar efter fel från Expo Push API
- Bekräfta att enheten har en aktiv internetanslutning och att aviseringsbehörigheter är aktiverade
- Kontrollera **Användarinställningar > Aviseringsmetoder > Push-aviseringar**: en enhet markerad **Tar inte emot aviseringar** har slutat ta emot dem och måste registreras igen (se nedan)

### Inget reglage för Critical Alerts i iOS-inställningarna

- Uppdatera OneUptime On-Call från App Store. Versioner före 1.5.0 byggdes utan Apples entitlement för kritiska larm, och iOS visar inget reglage Critical Alerts alls för dem
- Slå på **Settings > Notifications > Critical On-Call Alerts** i appen. iOS lägger till reglaget i sina egna inställningar först efter att appen har bett om behörigheten, och appen ber om den när den här inställningen slås på
- Att ta bort och lägga till aviseringsregler för jour eller push-enheter igen ändrar inte detta. Inställningen hör till appen på enheten, inte till en regel

### Kritiska larm åsidosätter inte tyst läge

- Kontrollera att reglaget är på för **den** enheten – inställningen gäller per enhet, och en ominstallation eller en ny telefon som konfigurerats från början skapar en ny enhetsregistrering (en telefon som konfigurerats från en säkerhetskopia av den gamla tar över den gamla telefonens registrering så snart den inte längre tar emot aviseringar, med den inställning appen hade)
- Kontrollera jourregeln för den allvarlighetsgraden under **Användarinställningar > Så når man mig**: en push-regel på ”Normal” följer telefonens ljudinställningar, oavsett vad enhetens reglage säger
- **iOS**: bekräfta att bygget har Apples entitlement för kritiska larm (se ovan), och att Critical Alerts är tillåtet under iOS Settings > Notifications > OneUptime On-Call
- **Android**: uppdatera OneUptime On-Call. Till och med version 1.8.0 förblir ett kritiskt larm tyst på en telefon som står på vibration eller tyst, oavsett appens inställningar
- **Samsung**: låt telefonen stå på Ljud. På Vibrera och på Tyst spelar den inga aviseringsljud alls, oavsett appens inställningar; Stör ej, eller ett läge som Sömn, håller natten lugn och låter larm ringa
- **Android**: bekräfta att appen har åtkomst till Stör ej under Settings > Notifications > Do Not Disturb access, och att alarm är tillåtna i Stör ej och i varje läge som slår på det
- **Android**: om du har valt ett larmljud måste även dess egen aviseringskanal få åsidosätta Stör ej; appens skärm Alarm Sound talar om när den inte får det
- Inställningsskärmen anger vilken av dessa som saknas; den läser tillbaka det aktuella tillståndet från operativsystemet i stället för att lita på vad appen senast begärde, och berättar för servern vad den hittar

### Pushar markerade som "inte levererade"

Att Expo tar emot en push betyder inte att den nådde enheten: Apple eller Google kan fortfarande avvisa den. OneUptime läser varje mobil pushs leveranskvitto ungefär 15 minuter efter att den skickats, via push-reläet när `EXPO_ACCESS_TOKEN` inte är satt. När kvittot rapporterar ett fel ändras push-loggen och larmets jourtidslinje från skickad till **Push notification not delivered**, med Expos felkod:

- `DeviceNotRegistered`: mobilappen har tagits bort från enheten, eller dess push-token är inte längre giltig. Se nästa avsnitt.
- `MessageRateExceeded`: för många aviseringar skickades till enheten på kort tid. Senare pushar till den skickas som vanligt.
- `MessageTooBig`: aviseringen var större än push-tjänsterna accepterar. OneUptime kortar aviseringar så att de får plats, så detta bör inte hända; rapportera det om det gör det.
- `InvalidCredentials` eller `MismatchSenderId`: push-inloggningsuppgifterna för det Expo-projekt som skickade pushen är inte giltiga. Med `EXPO_ACCESS_TOKEN` kontrollerar du ditt Expo-projekts push-inloggningsuppgifter; med standardreläet kontaktar du OneUptimes support. Varje push till den sortens telefon misslyckas då, så Admin Dashboard säger också att push misslyckas.

När Expo avvisar en push direkt anger push-loggen orsaken med en gång. Via push-reläet fungerar det också: reläet skickar vidare Expos felkod i stället för att svara med ett serverfel.

### "DeviceNotRegistered"-fel i loggarna

Expo rapporterar `DeviceNotRegistered` när mobilappen har tagits bort från enheten eller enhetens push-token inte längre är giltig. Oftast står det i en pushs leveranskvitto, som OneUptime läser ungefär 15 minuter efter pushen, och ibland avvisar Expo pushen direkt. Hur som helst slutar OneUptime skicka till den enheten. Den markeras som att den inte tar emot aviseringar i stället för att tas bort, så dess aviseringsregler finns kvar, och push-loggen och jourtidslinjen för larmet som inte kom fram anger varför. **Användarinställningar > Aviseringsmetoder > Push-aviseringar** visar den som **Tar inte emot aviseringar**. Ägarens andra enheter och aviseringsmetoder larmas fortfarande.

För att få tillbaka enheten öppnar du mobilappen på den medan du är inloggad. Appen registrerar sig igen, vilket förnyar dess push-token hos Expo, och enheten tar emot aviseringar igen med sina regler. Om appen har tagits bort installerar du den igen och loggar in. Ett kvitto för en push som skickades innan appen registrerade sig igen markerar inte enheten. När en uppdaterad mobilapp konfigureras på en ny telefon från en säkerhetskopia av den gamla, talar den om för OneUptime vilken push-token den hade tidigare; om den gamla telefonens enhet inte längre tar emot aviseringar tar den nya telefonen över den med dess regler.

Via push-reläet (ingen `EXPO_ACCESS_TOKEN`) fungerar detta på samma sätt: reläet rapporterar `DeviceNotRegistered` när det skickar en push, och läser de leveranskvitton som din instans frågar efter.

Om inget av detta hjälper kan du kontakta oss på [hello@oneuptime.com](mailto:hello@oneuptime.com) med felen från dina OneUptime-loggar.

### Admin Dashboard säger att push misslyckas

Admin Dashboard säger att push misslyckas när serverns egna push-aviseringar har slutat skickas: push-reläet, Expo Push eller Web Push avvisade dem, eller gick inte att nå. Det står också där när ett leveranskvitto säger att Apple eller Google avvisade push-inloggningsuppgifterna, trots att Expo fortsätter att ta emot pusharna. Det står sedan när, och vad som svarades eller vad du ska göra. En push som en enda enhet avvisade, till exempel en till en app som avinstallerats, räknas inte. Så snart en push skickas igen visas push som fungerande; efter avvisade inloggningsuppgifter först när ett kvitto säger att en push till den sortens telefon, iPhone eller Android, levererades, ungefär 15 minuter efter att den skickades. Skicka en test-push för att kontrollera.

## Air-gapped push med UnifiedPush

Web Push i webbläsaren (VAPID) levereras fortfarande via webbläsarleverantörernas push-servrar i molnet (`fcm.googleapis.com`, `push.services.mozilla.com`, `web.push.apple.com` och `notify.windows.com`), så Web Push i webbläsaren är inte air-gapped.

En Android-telefon utan Google Play Services, eller i ett nätverk utan väg till internet, kan få sina larm via [UnifiedPush](https://unifiedpush.org) i stället. En push-app i telefonen, till exempel [ntfy](https://docs.ntfy.sh), gör det som Googles push-tjänst annars gör: den håller kontakten med en push-server som du själv driver, och OneUptime skickar larmen till den servern. Telefonen behöver en version av OneUptime On-Call som är nyare än 1.8.0.

:::steps
1. Kör en push-server, till exempel en egen `ntfy`, där både OneUptime och telefonerna når den. Ange din OneUptime-server i `visitor-request-limit-exempt-hosts`, så att push-servern tar emot många larm på en gång.
2. Är åtkomsten till din `ntfy`-server begränsad låter du alla skriva till de ämnen den använder för UnifiedPush: `ntfy access '*' 'up*' write-only`. Lägg till en användare för telefonerna, som kan läsa dem: `ntfy user add phones` och `ntfy access phones 'up*' read-only`.
3. Har push-servern en privat adress tillåter du OneUptime att skicka till den: `webhooks.allowPrivateNetwork: true` i Helm eller `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` i Docker Compose. Är certifikatet signerat av din egen certifikatutfärdare ställer du också in `ssl.trustedCaBundle` eller `TRUSTED_CA_CERTIFICATES_FILE`.
4. Installera `ntfy`-appen på varje telefon och öppna den en gång. Gör din server till standardserver i appens inställningar, och lägg till användaren där om åtkomsten är begränsad. Stäng av batterioptimering för appen.
5. Installera OneUptime On-Call, logga in och tillåt aviseringar. I en telefon utan Googles push-tjänst registrerar appen sig själv hos push-appen. En telefon som har Googles push-tjänst men inte når den behöver appen byggd utan Google: `EXPO_ANDROID_DEGOOGLED=true`, se `packages/MobileApp/RELEASING.md`.
6. Stäng appen och skicka ett test till telefonen med **Testavisering**, under **Användarinställningar > Aviseringsmetoder > Push-aviseringar**.
:::

Larmen ser ut och ringer som via Google, med kritiska larm och med knappar för att bekräfta och eskalera. En OneUptime-server till och med 19.0.0 skickar dem som vanliga aviseringar, utan knapparna. Efter en omstart får en telefon inga larm förrän den har låsts upp en gång.

Varje larm är krypterat för telefonen det ska till (RFC 8291, `aes128gcm`), så push-servern och push-appen kan inte läsa det. OneUptime skickar ingen VAPID-nyckel, och en push-server som kräver en kan inte användas.

Svarar push-servern HTTP `404` eller `410` markerar OneUptime enheten som en som inte tar emot aviseringar och behåller dess jourregler. Tas push-appen bort, eller avslutar den telefonens registrering, visar telefonen en avisering om att larm inte längre når den och vad som ska göras.

För miljöer som helt förbjuder plattformsoberoende mobila runtimes kombinerar du [anpassade aviseringskanaler](/docs/self-hosted/custom-notification-channels#transport-via-mqtt-mäklare) i Enterprise Edition via MQTT med [mallen Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion), skriven helt i Kotlin, eller använder en intern [SMS- och samtalsgateway](/docs/self-hosted/sms-and-call-gateway).

## Nästa steg

:::cards
- [Mobilappar](/docs/mobile-desktop-apps/index): Installera appen OneUptime On-Call och logga in.
- [Felsökning av mobilappen](/docs/mobile-desktop-apps/faq-troubleshooting): Åtgärda problem med inloggning och aviseringar på telefonen.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Bestäm vem som larmas, och när.
- [Åtkomst till privat nätverk](/docs/self-hosted/private-network-access): Vad din server får nå i ditt eget nätverk.
- [Mätvärden för aviseringsleverans](/docs/self-hosted/notification-delivery-metrics): Räkna de push-aviseringar som Apple och Google tar emot, och dem de avvisar.
:::
