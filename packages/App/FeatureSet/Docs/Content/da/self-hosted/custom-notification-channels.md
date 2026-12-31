# Brugerdefinerede notifikationskanaler

En brugerdefineret kanal sender vagttilkald til en tjeneste, du selv driver: din virksomheds egen app, et personsøgersystem eller en gateway, der kontrollerer, hvad der forlader dit netværk. Du tilføjer den én gang for hele serveren, og alle kan tilkaldes gennem den uden at sætte noget op. I Admin Dashboard hedder de **Brugerdefinerede kanaler**.

> [!NOTE]
> Brugerdefinerede kanaler er en del af [OneUptime Enterprise Edition](/docs/self-hosted/enterprise) og kræver en Enterprise-licens, der omfatter dem. Community Edition har ingen side **Brugerdefinerede kanaler** og sender intet til en kanal. Se [Uden licens](#uden-licens).

:::cards
- [Tilføj en kanal](#tilføj-en-kanal): Et navn, en URL og en signeringshemmelighed.
- [Hvad din tjeneste modtager](#hvad-din-tjeneste-modtager): Én signeret JSON-anmodning pr. person pr. tilkald.
- [Reager på et tilkald](#reager-på-et-tilkald): Bekræft, eskalér eller løs fra din egen app.
- [Levering og nye forsøg](#levering-og-nye-forsøg): Hvad der sker, når din tjeneste er nede.
- [Andre notifikationer](#andre-notifikationer): Notifikationer til ejere, noter og vagter for dem, der vil have dem.
- [Uden licens](#uden-licens): Hvad der stopper, og hvad der bevares.
:::

## Sådan fungerer det

```mermaid title="Et tilkald gennem en brugerdefineret kanal"
flowchart TB
    OneUptime["OneUptime"]
    Service["Din tjeneste"]
    App["Din app"]
    OneUptime -->|"signeret<br/>JSON-anmodning"| Service
    Service -->|"notifikation"| App
    App -->|"Bekræft, Eskalér, Løs"| Service
    Service -->|"POST til handlingslinket"| OneUptime
```

Når en vagtpolitik tilkalder nogen, og vedkommendes vagtregel bruger kanalen, sender OneUptime en anmodning til kanalens URL. Den fortæller, hvem tilkaldet er til (navn og e-mail), og hvad det handler om, og indeholder links, som din tjeneste kalder, når personen bekræfter, eskalerer eller løser det i din app.

## Tilføj en kanal

1. Åbn **Indstillinger** i Admin Dashboard, derefter **Notifikationer > Brugerdefinerede kanaler** i sidemenuen (**Notifikationer** er foldet sammen fra start), og vælg **Add**.
2. Udfyld i trinnet **Channel**:
   - **Navn**: det, folk ser i deres notifikationsmetoder og i »Sådan når man mig«, for eksempel `CorpoApp`.
   - **Webhook URL**: hvor OneUptime sender hvert tilkald. Den kan ligge på dit private netværk.
   - **Signeringshemmelighed**: OneUptime laver en til dig. Kopiér den ind i din tjeneste, som kontrollerer hver anmodning med den. Du kan se den igen ved at redigere kanalen.
3. Gem i trinnet **Delivery**, og vælg derefter **Send test** for at sende din tjeneste en [testanmodning](#testanmodninger).

I trinnet **Delivery** er **Page everyone through this channel** slået til. OneUptime tilføjer så kanalen til alles »Sådan når man mig« i hvert projekt, også for dem, der senere slutter sig til et projekt, og bruger den til at nå en vagthavende, der ikke har noget trin for det, der udløste tilkaldet. Slå det fra, så folk selv kan tilføje kanalen til deres »Sådan når man mig«.

Folk ser kanalen under **Brugerindstillinger**, derefter **Notifikationsmetoder**, derefter **Brugerdefinerede kanaler**, med en knap **Send test**, og vælger den i »Sådan når man mig« som `Custom Channel: CorpoApp`. De skal ikke sætte noget op: Din tjeneste får at vide, hvem hvert tilkald er til.

For at stoppe udsendelsen uden at ændre nogens regler skal du vælge **Deaktivér** i kanalens ⋯-menu eller redigere kanalen og slå **Til** fra; **Aktivér** i samme menu slår den til igen. Tilkald, der ville være gået til den, registreres i vagtloggen som ikke sendt. Når du aktiverer den igen, får de personer, der sluttede sig til et projekt, mens den var slået fra, kanalen, hvis **Page everyone through this channel** er slået til; alle andres regler forbliver, som de er. Sletter du en kanal, slettes alle vagtregler, der bruger den.

## Hvad din tjeneste modtager

Hvert tilkald er en `POST`-anmodning med en JSON-body:

| Header | Hvad den indeholder |
| --- | --- |
| `Content-Type` | `application/json` |
| `X-OneUptime-Event` | Hændelsestypen, for eksempel `on-call.incident.created` |
| `X-OneUptime-Signature` | `sha256=` og den hexadecimale HMAC-SHA256 af den rå body, lavet med kanalens signeringshemmelighed |

```json title="Et tilkald om en hændelse"
{
  "version": 1,
  "event": "on-call.incident.created",
  "notificationId": "5f2c8a1e-6b1d-4c3a-9e7f-2a4b6c8d0e1f",
  "sentAt": "2026-10-27T03:14:15.000Z",
  "channel": { "id": "0b7e…", "name": "CorpoApp" },
  "title": "New Incident INC-42: API latency high",
  "message": "A new incident has been created: INC-42 (API latency high) in Agency A. Click to view details.",
  "project": { "id": "8d1f…", "name": "Agency A" },
  "team": { "id": "2c9a…", "name": "SRE" },
  "user": { "id": "4e6b…", "name": "Jane Tan", "email": "jane@example.com" },
  "recordType": "incident",
  "record": {
    "id": "9a3c…",
    "number": "INC-42",
    "title": "API latency high",
    "description": "p95 latency above 2 seconds for 5 minutes.",
    "severity": "Critical",
    "state": "Created",
    "url": "https://oneuptime.example.com/dashboard/8d1f…/incidents/9a3c…"
  },
  "onCallPolicy": { "id": "1d4e…", "name": "Primary" },
  "escalationRule": { "id": "7b2f…", "name": "Level 1" },
  "isPageAgain": false,
  "isObserverPage": false,
  "actions": {
    "acknowledge": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/acknowledge?token=…",
    "escalate": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/escalate?token=…",
    "resolve": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/resolve?token=…"
  }
}
```

| Felt | Hvad det er |
| --- | --- |
| `version` | `1`. Der bliver kun tilføjet felter til denne version. |
| `event` | `on-call.incident.created`, `on-call.alert.created`, `on-call.incidentEpisode.created`, `on-call.alertEpisode.created`, `notification` for [andre notifikationer](#andre-notifikationer) eller `test` |
| `notificationId` | Én pr. person pr. tilkald. Brug den til at kassere en anmodning, du allerede har behandlet. |
| `title`, `message` | Klar til at blive vist, sådan som en push-notifikation ville vise dem |
| `user` | Hvem tilkaldet er til. Find personens konto i din app ud fra `email` eller `id`. |
| `team` | Det team, personen blev tilkaldt gennem, eller `null`, når personen blev tilkaldt direkte |
| `recordType`, `record` | Hvad tilkaldet handler om: en `incident`, `alert`, `incidentEpisode` eller `alertEpisode` |
| `onCallPolicy`, `escalationRule` | Den politik og det niveau, der tilkaldte personen |
| `isPageAgain` | `true`, når posten blev bekræftet for et stykke tid siden og stadig ikke er løst |
| `isObserverPage` | `true`, når personen tilkaldes som observatør: holdes orienteret, mens andre håndterer den. At kvittere for tilkaldelsen siger kun, at de har set den |
| `actions` | De links, din tjeneste kalder for at [reagere på tilkaldet](#reager-på-et-tilkald) |

Et tilkald til flere personer er én anmodning pr. person, hver med den persons egne links, så OneUptime ved, hvem der svarede. Titlen, beskeden og beskrivelsen er tilsammen begrænset til 16.384 tegn; en længere beskrivelse bliver afkortet og slutter med "… (truncated — see OneUptime for the full text)".

### Kontrollér signaturen

Beregn HMAC'en af anmodningens rå body, før du parser den, og sammenlign den med headeren:

```javascript title="Node.js"
const crypto = require("crypto");

function isFromOneUptime(rawBody, signatureHeader, secret) {
  const expected =
    "sha256=" + crypto.createHmac("sha256", secret).update(rawBody).digest("hex");
  const received = String(signatureHeader || "");

  return (
    received.length === expected.length &&
    crypto.timingSafeEqual(Buffer.from(received), Buffer.from(expected))
  );
}
```

## Reager på et tilkald

Når personen trykker på en knap i din app, sender din tjeneste en `POST`-anmodning til det tilsvarende link i `actions`. Der kræves ingen API-nøgle: Hvert link bærer et token til netop det tilkald, som er gyldigt i 7 dage, og handlingen registreres som udført af den person, der blev tilkaldt.

| Handling | Hvad den gør |
| --- | --- |
| `acknowledge` | Bekræfter personens tilkald og dermed hændelsen, advarslen eller episoden |
| `escalate` | Personen kan ikke tage det: tilkalder nu næste niveau i vagtpolitikken og holder op med at tilkalde personen |
| `resolve` | Løser hændelsen, advarslen eller episoden, hvis personens egne tilladelser giver lov til det |

```bash title="Bekræft et tilkald"
curl -X POST "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/acknowledge?token=…"
```

Svaret fortæller, hvad der skete, med ord, som din app kan vise, som de er:

```json title="Svaret"
{
  "action": "acknowledge",
  "result": "acknowledged",
  "message": "Acknowledged."
}
```

`result` er en af `acknowledged`, `alreadyAcknowledged`, `escalated`, `notEscalated`, `resolved` og `alreadyResolved`. Et udløbet eller forkert link afvises med en 4xx-status og en besked.

## Andre notifikationer

Tilkald er ikke de eneste notifikationer, folk får: OneUptime fortæller dem også, når en hændelse, de ejer, skifter tilstand, når der bliver skrevet en note, når deres vagt begynder, og mere. Hver person vælger, hvor hver af dem skal hen, under **Brugerindstillinger > Notifikationsindstillinger**, som har en kolonne **Brugerdefinerede kanaler**, så længe en kanal er slået til. Den er slået fra for alle, indtil de selv slår den til.

En notifikation går til hver kanal, der er slået til, som én anmodning pr. kanal, med `event` sat til `notification`:

```json title="En notifikation"
{
  "version": 1,
  "event": "notification",
  "notificationId": null,
  "sentAt": "2026-10-27T03:20:00.000Z",
  "channel": { "id": "0b7e…", "name": "CorpoApp" },
  "title": "Incident INC-42 acknowledged",
  "message": "Incident INC-42 (API latency high) was acknowledged in Agency A.",
  "project": { "id": "8d1f…", "name": "Agency A" },
  "team": null,
  "user": { "id": "4e6b…", "name": "Jane Tan", "email": "jane@example.com" },
  "recordType": null,
  "record": null,
  "onCallPolicy": null,
  "escalationRule": null,
  "isPageAgain": false,
  "isObserverPage": false,
  "actions": null,
  "notificationType": "Send incident state changed notification when I am the owner of the incident",
  "url": "https://oneuptime.example.com/dashboard/8d1f…/incidents/9a3c…"
}
```

`title` og `message` er det, personens push-notifikation ville sige. `notificationType` angiver den indstilling, den blev sendt for, og `url` linker til det, den handler om, eller er `null`. Der er intet at reagere på, så `actions` er `null`.

## Levering og nye forsøg

En anmodning tæller som leveret, når din tjeneste svarer med en 2xx-status inden for 10 sekunder. En anmodning, den ikke svarede på eller svarede med 408, 429 eller en 5xx-status, sendes igen efter 1 sekund og efter yderligere 4 sekunder: tre forsøg i alt. Ved enhver anden 4xx-status sendes den ikke igen. Hvordan hver besked gik, tælles i [Metrikker for notifikationslevering](/docs/self-hosted/notification-delivery-metrics) efter kanalens ID og navn.

Resultatet af hvert forsøg står i personens vagtlog med kanalens navn og den status, din tjeneste svarede med, aldrig URL'en. Et tilkald, der ikke bliver leveret, stopper ikke vagtpolitikken: Hvis ingen bekræfter, eskalerer den som sædvanlig. Behold en e-mail- eller SMS-regel længere nede i dine regler, hvis din tjeneste er den eneste måde at nå folk på.

### Når en kanal holder op med at levere

På siden **Brugerdefinerede kanaler** siger hver kanals **Status**, hvordan dens tilkald går. **Fejler** siger, siden hvornår de ikke er kommet igennem, og hvorfor: den status, din tjeneste svarede med, f.eks. HTTP 503, eller at den ikke svarede i tide, afviste forbindelsen, har et værtsnavn, der ikke findes, eller et TLS-certifikat, OneUptime afviser. **Virker** siger, hvornår et tilkald sidst kom igennem, og **Ikke testet**, at intet tilkald eller test er gået igennem den endnu. Den nævner aldrig URL'en.

Mens en kanal, der er slået til, fejler, viser OneUptime-tilstand i Admin Dashboard den som noget, der skal rettes, når den tilkalder alle. Masteradministratorer får besked via deres [Besked om nedbrud](/docs/emails/email-providers#få-besked-når-e-mail-eller-sonderne-stopper) og én gang til, når kanalerne leverer igen.

Det næste tilkald eller **Send test**, der kommer igennem, rydder det. Gemmer du en anden URL eller signeringshemmelighed, bliver kanalen **Ikke testet** igen.

## Testanmodninger

**Send test** på siden i Admin Dashboard eller i en persons notifikationsmetoder sender en anmodning med `event` sat til `test`, den person, der trykkede, som `user` og `notificationId`, `record` og `actions` sat til `null`. Brug den til at prøve din tjeneste, før et rigtigt tilkald kommer.

## MQTT-broker som transport

Ud over HTTP-webhooks kan en brugerdefineret kanal publicere direkte til en intern **MQTT**-broker (såsom Mosquitto, EMQX, HiveMQ eller VerneMQ), uden at du udruller en HTTP-til-MQTT-bro som sidecar.

1. Gå til **Admin Dashboard > Indstillinger > Notifikationer > Brugerdefinerede kanaler**, vælg **Tilføj**, og sæt **Transport** til **MQTT-mægler**.
2. Udfyld følgende i trinnet **MQTT-mægler**:
   - **Mægler-URL**: en adresse med `mqtt://`, `mqtts://`, `ws://` eller `wss://` (adresser på private netværk følger OneUptimes tilladelsesliste for webhooks til private netværk).
   - **Emneskabelon**: er som standard `oneuptime/pages/{{user.email}}`. Understøttede variabler er `{{user.id}}`, `{{user.email}}`, `{{project.id}}`, `{{event}}`, `{{recordType}}` og `{{channel.id}}`. De værdier, der sættes ind, renses automatisk for MQTT-jokertegn (`+`, `#`), skråstreger (`/`) og kontroltegn.
   - **Brugernavn** og **Adgangskode**: valgfrie loginoplysninger til brokeren, som gemmes krypteret.
3. Fold **Flere felter** ud for at angive **QoS-niveau** (`0`, `1` som standard eller `2`), **Behold beskeder**, **Præfiks for klient-ID**, **Klientcertifikat (PEM)** / **Privat klientnøgle (PEM)** til gensidig TLS (mTLS) og, hvis du vil, et **CA-certifikat (PEM)** kun for denne kanal, som OneUptime stoler på ved siden af klyngens `ssl.trustedCaBundle` / `NODE_EXTRA_CA_CERTS`.

OneUptime publicerer præcis den samme kanoniske JSON v1-payload (inklusive de signerede URL'er `actions.acknowledge`, `actions.escalate` og `actions.resolve`, der gælder i 7 dage). På MQTT 5.0-brokere sendes `X-OneUptime-Signature` (`sha256=<hex>`) og `X-OneUptime-Event` med som User Properties i MQTT 5.0, så abonnenter kan kontrollere ægtheden med det samme HMAC-SHA256-tjek som for HTTP-webhooks. OneUptime går automatisk tilbage til MQTT 3.1.1 for brokere, der ikke understøtter MQTT 5.0.

Til regulerede eller Google-frie Android-enheder, hvor Google Play Services, Firebase/FCM og runtimes på tværs af platforme er forbudt, er der [skabelonen Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) i ren Kotlin, som kan revideres og er klar til MDM. Den understøtter TLS/mTLS med en intern CA, HMAC-verifikation af `X-OneUptime-Signature`, administreret konfiguration via `app_restrictions.xml` og Bekræft, Eskalér og Løs med 1 tryk i notifikationen, uden at gemme API-nøgler på enheden.

## Uden licens

Brugerdefinerede kanaler virker i Enterprise Editions prøveperiode på 14 dage og i henstandsperioden på 30 dage, efter at en licens er udløbet. Derefter, eller med en licens, der ikke omfatter dem:

- **Der sendes intet til en brugerdefineret kanal.** Et tilkald, der ville være gået til en, registreres i personens vagtlog som ikke sendt, og det samme gælder en test.
- **Kanaler bliver ikke længere tilbudt.** De forsvinder fra folks notifikationsmetoder, vagtregler og notifikationsindstillinger, og parathed og reserven holder op med at tælle dem med.
- **Teamets overholdelse kontrollerer ikke brugerdefinerede kanaler.** En overholdelsesregel for et team, der kræver en brugerdefineret kanal, viser **Ikke kontrolleret**, og medlemmer kontrolleres ikke for den, før en brugerdefineret kanal igen kan bære et tilkald.
- **Siden er skrivebeskyttet.** Du kan se og slette kanaler, men ikke tilføje eller ændre dem, og ingen kan pege en regel eller en notifikationsindstilling på en kanal.
- **Intet bliver slettet.** Kanalerne og de vagtregler og indstillinger, der bruger dem, bevares.

Alt fortsætter, så snart en licens er aktiveret, uden genstart. Folk, der kom med i et projekt, mens brugerdefinerede kanaler var stoppet, får ikke en kanal, der tilkalder alle, i deres regler: De kan selv tilføje den.
