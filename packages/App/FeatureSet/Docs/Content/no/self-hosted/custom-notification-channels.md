# Egendefinerte varslingskanaler

En egendefinert kanal sender vakttilkallinger til en tjeneste du selv drifter: bedriftens egen app, et personsøkersystem eller en gateway som kontrollerer hva som forlater nettverket ditt. Du legger den til én gang, for hele serveren, og alle kan tilkalles gjennom den uten å sette opp noe. I Admin Dashboard heter de **Egendefinerte kanaler**.

> [!NOTE]
> Egendefinerte kanaler er en del av [OneUptime Enterprise Edition](/docs/self-hosted/enterprise) og krever en Enterprise-lisens som omfatter dem. Community Edition har ingen side **Egendefinerte kanaler** og sender ingenting til en kanal. Se [Uten lisens](#uten-lisens).

:::cards
- [Legg til en kanal](#legg-til-en-kanal): Et navn, en URL og en signeringshemmelighet.
- [Hva tjenesten din mottar](#hva-tjenesten-din-mottar): Én signert JSON-forespørsel per person per tilkalling.
- [Handle på en tilkalling](#handle-på-en-tilkalling): Bekreft, eskaler eller løs fra din egen app.
- [Levering og nye forsøk](#levering-og-nye-forsøk): Hva som skjer når tjenesten din er nede.
- [Andre varslinger](#andre-varslinger): Varslinger til eiere, notater og vakter, for dem som vil ha dem.
- [Uten lisens](#uten-lisens): Hva som stopper, og hva som beholdes.
:::

## Slik fungerer det

```mermaid title="En tilkalling gjennom en egendefinert kanal"
flowchart TB
    OneUptime["OneUptime"]
    Service["Tjenesten din"]
    App["Appen din"]
    OneUptime -->|"signert JSON-forespørsel"| Service
    Service -->|"varsling"| App
    App -->|"Bekreft, Eskaler, Løs"| Service
    Service -->|"POST til handlingslenken"| OneUptime
```

Når en vaktpolicy tilkaller noen og vaktregelen deres bruker kanalen, sender OneUptime en forespørsel til kanalens URL. Den forteller hvem tilkallingen er til (navn og e-post) og hva den gjelder, og har med lenker som tjenesten din kaller når personen bekrefter, eskalerer eller løser den i appen din.

## Legg til en kanal

1. Åpne **Innstillinger** i Admin Dashboard, deretter **Varslinger > Egendefinerte kanaler** i sidemenyen (**Varslinger** er slått sammen fra start), og velg **Add**.
2. Fyll ut i trinnet **Channel**:
   - **Navn**: det folk ser i varslingsmetodene og vaktreglene sine, for eksempel `CorpoApp`.
   - **Webhook URL**: hvor OneUptime sender hver tilkalling. Den kan ligge på det private nettverket ditt.
   - **Signeringshemmelighet**: OneUptime lager en for deg. Kopier den inn i tjenesten din, som kontrollerer hver forespørsel med den. Du kan se den igjen ved å redigere kanalen.
3. Lagre i trinnet **Delivery**, og velg deretter **Send test** for å sende tjenesten din en [testforespørsel](#testforespørsler).

I trinnet **Delivery** er **Page everyone through this channel** slått på. OneUptime legger da kanalen til i alles vaktregler i hvert prosjekt, og i reglene til alle som blir med i et prosjekt senere, og bruker den til å nå en vakthavende som ikke har noen regel for det som utløste tilkallingen. Slå det av for å la folk legge til kanalen i reglene sine selv.

Folk ser kanalen under **Brukerinnstillinger**, deretter **Varslingsmetoder**, deretter **Egendefinerte kanaler**, med en knapp **Send test**, og velger den i vaktreglene sine som `Custom Channel: CorpoApp`. De setter ikke opp noe: Tjenesten din får vite hvem hver tilkalling er til.

For å slutte å sende uten å endre noens regler velger du **Deaktiver** i kanalens ⋯-meny, eller redigerer kanalen og slår av **På**; **Aktiver** i samme meny slår den på igjen. Tilkallinger som ville ha gått til den, registreres i vaktloggen som ikke sendt. Når du aktiverer den igjen, får de som ble med i et prosjekt mens den var slått av, kanalen, hvis **Page everyone through this channel** er slått på; reglene til alle andre forblir som de er. Sletter du en kanal, slettes alle vaktregler som bruker den.

## Hva tjenesten din mottar

Hver tilkalling er en `POST`-forespørsel med en JSON-body:

| Header | Hva den inneholder |
| --- | --- |
| `Content-Type` | `application/json` |
| `X-OneUptime-Event` | Hendelsestypen, for eksempel `on-call.incident.created` |
| `X-OneUptime-Signature` | `sha256=` og den heksadesimale HMAC-SHA256-en av den rå bodyen, laget med kanalens signeringshemmelighet |

```json title="En tilkalling om en hendelse"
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

| Felt | Hva det er |
| --- | --- |
| `version` | `1`. Denne versjonen får bare nye felt lagt til. |
| `event` | `on-call.incident.created`, `on-call.alert.created`, `on-call.incidentEpisode.created`, `on-call.alertEpisode.created`, `notification` for [andre varsler](#andre-varslinger), eller `test` |
| `notificationId` | Én per person per tilkalling. Bruk den til å forkaste en forespørsel du allerede har behandlet. |
| `title`, `message` | Klare til å vises, slik en push-varsling ville vist dem |
| `user` | Hvem tilkallingen er til. Finn kontoen i appen din ut fra `email` eller `id`. |
| `team` | Teamet personen ble tilkalt gjennom, eller `null` når personen ble tilkalt direkte |
| `recordType`, `record` | Hva tilkallingen gjelder: en `incident`, `alert`, `incidentEpisode` eller `alertEpisode` |
| `onCallPolicy`, `escalationRule` | Policyen og nivået som tilkalte personen |
| `isPageAgain` | `true` når posten ble bekreftet for en stund siden og fortsatt ikke er løst |
| `isObserverPage` | `true` når personen tilkalles som observatør: holdes orientert mens andre håndterer den. Å bekrefte tilkallingen betyr bare at de har sett den |
| `actions` | Lenkene tjenesten din kaller for å [handle på tilkallingen](#handle-på-en-tilkalling) |

En tilkalling til flere personer er én forespørsel per person, hver med lenkene til akkurat den personen, slik at OneUptime vet hvem som svarte. Tittelen, meldingen og beskrivelsen er til sammen begrenset til 16 384 tegn; en lengre beskrivelse blir kuttet og slutter med «… (truncated — see OneUptime for the full text)».

### Kontroller signaturen

Regn ut HMAC-en av forespørselens rå body før du parser den, og sammenlign den med headeren:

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

## Handle på en tilkalling

Når personen trykker på en knapp i appen din, sender tjenesten din en `POST`-forespørsel til den tilhørende lenken i `actions`. Det trengs ingen API-nøkkel: Hver lenke har med seg et token for akkurat den tilkallingen, gyldig i 7 dager, og handlingen registreres som utført av personen som ble tilkalt.

| Handling | Hva den gjør |
| --- | --- |
| `acknowledge` | Bekrefter personens tilkalling, og med den hendelsen, varselet eller episoden |
| `escalate` | Personen kan ikke ta den: tilkaller nå neste nivå i vaktpolicyen og slutter å tilkalle personen |
| `resolve` | Løser hendelsen, varselet eller episoden, hvis personens egne tillatelser tillater det |

```bash title="Bekreft en tilkalling"
curl -X POST "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/acknowledge?token=…"
```

Svaret forteller hva som skjedde, med ord appen din kan vise som de er:

```json title="Svaret"
{
  "action": "acknowledge",
  "result": "acknowledged",
  "message": "Acknowledged."
}
```

`result` er en av `acknowledged`, `alreadyAcknowledged`, `escalated`, `notEscalated`, `resolved` og `alreadyResolved`. En utløpt eller feil lenke avvises med en 4xx-status og en melding.

## Andre varslinger

Tilkallinger er ikke de eneste varslingene folk får: OneUptime forteller dem også når en hendelse de eier, endrer tilstand, når et notat blir publisert, når vakten deres begynner, og mer. Hver person velger hvor hvert av dem skal, under **Brukerinnstillinger > Varslingsinnstillinger**, som har en kolonne **Egendefinerte kanaler** så lenge en kanal er slått på. Den er slått av for alle til de slår den på selv.

En varsling går til hver kanal som er slått på, som én forespørsel per kanal, med `event` satt til `notification`:

```json title="En varsling"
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

`title` og `message` er det personens push-varsling ville sagt. `notificationType` navngir innstillingen det ble sendt for, og `url` lenker til den varslingen gjelder, eller er `null`. Det er ingenting å handle på, så `actions` er `null`.

## Levering og nye forsøk

En forespørsel regnes som levert når tjenesten din svarer med en 2xx-status innen 10 sekunder. En forespørsel den ikke svarte på, eller svarte på med 408, 429 eller en 5xx-status, sendes på nytt etter 1 sekund og etter ytterligere 4 sekunder: tre forsøk i alt. Ved alle andre 4xx-statuser sendes den ikke på nytt. Hvordan hver melding gikk, telles i [Målinger for varslingslevering](/docs/self-hosted/notification-delivery-metrics) etter kanalens ID og navn.

Utfallet av hvert forsøk står i personens vaktlogg, med kanalens navn og statusen tjenesten din svarte med, aldri URL-en. En tilkalling som ikke blir levert, stopper ikke vaktpolicyen: Hvis ingen bekrefter, eskalerer den som vanlig. Ha en e-post- eller SMS-regel lenger ned i reglene dine hvis tjenesten din er den eneste måten å nå folk på.

### Når en kanal slutter å levere

På siden **Egendefinerte kanaler** sier hver kanals **Status** hvordan tilkallingene går. **Feiler** sier siden når de ikke har kommet fram, og hvorfor: statusen tjenesten din svarte, for eksempel HTTP 503, eller at den ikke svarte i tide, avviste tilkoblingen, har et vertsnavn som ikke finnes, eller et TLS-sertifikat OneUptime avviser. **Fungerer** sier når en tilkalling sist kom fram, og **Ikke testet** at ingen tilkalling eller test har gått gjennom den ennå. Den nevner aldri URL-en.

Så lenge en kanal som er på, feiler, viser OneUptime-tilstand i Admin Dashboard den, som noe som må rettes når den tilkaller alle. Hovedadministratorer får beskjed gjennom [Varslinger om brudd](/docs/emails/email-providers#få-beskjed-når-e-post-eller-sondene-stopper), og én gang til når kanalene leverer igjen.

Den neste tilkallingen eller **Send test** som kommer fram, fjerner det. Å lagre en annen URL eller signeringshemmelighet gjør kanalen **Ikke testet** igjen.

## Testforespørsler

**Send test**, på siden i Admin Dashboard eller i en persons varslingsmetoder, sender en forespørsel med `event` satt til `test`, personen som trykket, som `user`, og `notificationId`, `record` og `actions` satt til `null`. Bruk den til å prøve tjenesten din før en ekte tilkalling kommer.

## MQTT Broker Transport

In addition to HTTP webhooks, a custom channel can publish directly to an internal **MQTT** broker (such as Mosquitto, EMQX, HiveMQ, or VerneMQ) without deploying an HTTP-to-MQTT sidecar bridge.

1. In **Admin Dashboard > Settings > Notifications > Custom Channels**, select **Add** and set **Transport** to **MQTT Broker**.
2. On the **MQTT Broker** step, configure:
   - **Broker URL**: `mqtt://`, `mqtts://`, `ws://`, or `wss://` address (private-network addresses follow OneUptime's private-network webhook allowlist).
   - **Topic Template**: defaults to `oneuptime/pages/{{user.email}}`. Supported variables are `{{user.id}}`, `{{user.email}}`, `{{project.id}}`, `{{event}}`, `{{recordType}}`, and `{{channel.id}}`. Interpolated values are automatically sanitized against MQTT wildcards (`+`, `#`), slashes (`/`), and control characters.
   - **Username** and **Password**: optional broker credentials, stored encrypted at rest.
3. Expand **More fields** to set **QoS Level** (`0`, `1` default, or `2`), **Retain Messages**, **Client ID Prefix**, **Client Certificate (PEM)** / **Client Private Key (PEM)** for mutual TLS (mTLS), and an optional per-channel **CA Certificate (PEM)** trusted alongside the cluster `ssl.trustedCaBundle` / `NODE_EXTRA_CA_CERTS`.

OneUptime publishes the exact same canonical JSON v1 payload (including the 7-day signed `actions.acknowledge`, `actions.escalate`, and `actions.resolve` URLs). On MQTT 5.0 brokers, `X-OneUptime-Signature` (`sha256=<hex>`) and `X-OneUptime-Event` are attached as MQTT 5.0 User Properties so subscribers can verify authenticity using the same HMAC-SHA256 check as HTTP webhooks. OneUptime automatically falls back to MQTT 3.1.1 for brokers that do not support MQTT 5.0.

For regulated or de-Googled Android devices where Google Play Services, Firebase/FCM, and cross-platform runtimes are prohibited, see the auditable, MDM-ready pure-Kotlin [Android MQTT On-Call Companion template](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) (supports internal CA TLS/mTLS, `X-OneUptime-Signature` HMAC verification, `app_restrictions.xml` managed configuration, and 1-tap Acknowledge, Escalate, and Resolve notification actions without storing API keys on the device).

## Uten lisens

Egendefinerte kanaler virker i Enterprise Editions prøveperiode på 14 dager og i fristen på 30 dager etter at en lisens har utløpt. Etter det, eller med en lisens som ikke omfatter dem:

- **Ingenting sendes til en egendefinert kanal.** En tilkalling som ville ha gått til en, registreres i personens vaktlogg som ikke sendt, og det samme gjør en test.
- **Kanaler tilbys ikke lenger.** De forsvinner fra folks varslingsmetoder, vaktregler og varslingsinnstillinger, og beredskapen og reserveløsningen slutter å telle dem med.
- **Teamets samsvar kontrollerer ikke egendefinerte kanaler.** En samsvarsregel for et team som krever en egendefinert kanal, viser **Ikke kontrollert**, og medlemmer kontrolleres ikke for den før en egendefinert kanal igjen kan bære en tilkalling.
- **Siden er skrivebeskyttet.** Du kan se og slette kanaler, men ikke legge til eller endre dem, og ingen kan peke en regel eller en varslingsinnstilling mot en kanal.
- **Ingenting slettes.** Kanalene, og vaktreglene og innstillingene som bruker dem, beholdes.

Alt fortsetter så snart en lisens er aktivert, uten omstart. Folk som ble med i et prosjekt mens egendefinerte kanaler var stoppet, får ikke en kanal som tilkaller alle, i reglene sine: De kan legge den til selv.
