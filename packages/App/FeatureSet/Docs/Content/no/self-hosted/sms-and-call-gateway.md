# SMS- og anropsgateway

OneUptime kan sende SMS og anrop gjennom en gateway du selv drifter, i stedet for Twilio. Bruk den når reglene dine krever at hver melding går gjennom din egen SMS- og taleleverandør, eller gjennom et system som kontrollerer den før den forlater nettverket ditt. OneUptime sender hver SMS og hvert anrop til gatewayen din som en signert JSON-forespørsel, og gatewayen din leverer den.

:::cards
- [Sett opp gatewayen](#sett-opp-gatewayen): En URL, og en signeringshemmelighet som lages for deg.
- [Hva gatewayen din mottar](#hva-gatewayen-din-mottar): Én signert JSON-forespørsel per SMS eller anrop.
- [Anrop på andre språk](#anrop-på-andre-språk): La hvert anrop snakke språket personen bruker OneUptime på.
- [Handle på en tilkalling](#handle-på-en-tilkalling): Bekreft, eskaler eller løs fra et anrop eller et svar.
- [Levering og nye forsøk](#levering-og-nye-forsøk): Hva som skjer når gatewayen din er nede.
:::

## Slik fungerer det

```mermaid title="En SMS gjennom din egen gateway"
flowchart TB
    OneUptime["OneUptime"]
    Gateway["Gatewayen din"]
    Provider["SMS- og<br/>taleleverandøren din"]
    Phone["Telefon"]
    OneUptime -->|"signert JSON-forespørsel"| Gateway
    Gateway --> Provider
    Provider --> Phone
```

Gatewayen tar plassen til serverens egen Twilio-konto for alt som ellers ville gått gjennom den: vakttilkallinger, varslinger, verifiseringskoder og SMS til abonnenter på statussider. Prosjekter som legger til sin egen Twilio-konfigurasjon på kortet **Twilio-konfigurasjon** under **Prosjektinnstillinger > Varslinger > Varslingskanaler**, sender fortsatt gjennom den konfigurasjonen. Hvert prosjekts brytere for SMS og anrop, og saldoen der fakturering er slått på, kontrolleres som for Twilio.

## Sett opp gatewayen

:::steps
1. I Admin Dashboard går du til **Innstillinger > Anrop og SMS** og klikker på **Edit Provider** på kortet **SMS and Call Provider**.
2. Velg **Your own gateway**, og skriv inn **Gateway URL**. Gatewayen kan ligge på det private nettverket ditt.
3. Lagre. OneUptime lager en signeringshemmelighet for deg. Kopier den fra kortet inn i gatewayen din.
4. Klikk på **Sjekk gateway**. Gatewayen din skal svare med en 2xx-status og ikke sende noe.
:::

For å bytte ut hemmeligheten tømmer du **Signeringshemmelighet** under **Flere felt** og lagrer: OneUptime lager en ny. For å gå tilbake til Twilio velger du **Twilio** og lagrer. Hvis SMS-er og anrop hver har sin egen leverandør under **SMS- og anropsleverandører**, vises ikke dette kortet: Velg **Custom Webhook Gateway** der for hver av dem.

## Hva gatewayen din mottar

Hver SMS og hvert anrop er én `POST`-forespørsel med en JSON-body og disse headerne:

| Header | Verdi |
| --- | --- |
| `Content-Type` | `application/json` |
| `X-OneUptime-Event` | `sms`, `call` eller `test` |
| `X-OneUptime-Signature` | `sha256=` etterfulgt av HMAC-SHA256 av bodyen i heks, med signeringshemmeligheten som nøkkel |
| `User-Agent` | `OneUptime-CallAndSmsGateway/1.0` |

```json title="En vakttilkalling på SMS"
{
  "version": 1,
  "event": "sms",
  "id": "7c5b0d0e-3e5f-4d1a-9a4f-2b8e6c1d9f00",
  "sentAt": "2026-10-27T09:30:00.000Z",
  "to": "+15551234567",
  "message": "OneUptime: A new alert has been created. Alert #42: Database is down…",
  "isSensitive": false,
  "project": {
    "id": "0f6b8c3a-1d2e-4f5a-8b9c-0d1e2f3a4b5c",
    "name": "Production"
  },
  "actions": {
    "acknowledge": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/acknowledge?token=…",
    "escalate": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/escalate?token=…",
    "resolve": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/resolve?token=…"
  },
  "inLanguage": null
}
```

| Felt | Hva det er |
| --- | --- |
| `version` | Alltid `1` for denne formen. Det blir bare lagt til felt i den. |
| `event` | `sms`, `call` eller `test`, som i `X-OneUptime-Event`. |
| `id` | Unik for denne meldingen, og den samme i hvert forsøk på å levere den: Bruk den til å se bort fra en melding du allerede har sendt. |
| `sentAt` | Når OneUptime sendte den, i ISO 8601. |
| `to` | Telefonnummeret, i E.164-format. `null` i en test. |
| `message` | SMS-en, eller det anropet sier. En SMS er på høyst 1 600 tegn, og teksten i et anrop på høyst 16 384. En lengre tekst kuttes og slutter med en merknad om at resten finnes i OneUptime. |
| `isSensitive` | `true` for en verifiseringskode. Hold meldingen, og den i `inLanguage`, utenfor dine egne logger. |
| `project` | Prosjektets `id` og `name`, eller `null` når ikke noe prosjekt sendte den. |
| `actions` | For en vakttilkalling lenkene som handler på den. Ellers `null`. |
| `inLanguage` | For et anrop til noen som bruker OneUptime på et annet språk enn engelsk: `language`, språkets kode, og `message`, det anropet sier på språket. Ellers `null`, og for hver SMS, som allerede er på personens språk. Se [Anrop på andre språk](#anrop-på-andre-språk). |
| `statusCallbackUrl` | Hvor gatewayen din melder hva som ble av meldingen, mens **Statustilbakeringing** er på. Utelatt ellers. Se [Levering og nye forsøk](#levering-og-nye-forsøk). |

Et anrop beskrives i stedet for å skrives som et manus: `message` er det anropet sier, uten Twilios «trykk 1 for å bekrefte». Tilby handlingene på din egen måte, for eksempel med tastetrykk, og kall den tilsvarende lenken.

### Anrop på andre språk

Et anrop til noen som bruker OneUptime på et annet språk, har ordene sine med to ganger: på engelsk, i `message`, som alle anrop har, og på personens språk, i `inLanguage`. Gatewayen din velger stemmen, så OneUptime kan ikke vite hvilke språk den snakker. Når gatewayen din har en stemme på `inLanguage.language`, lar du den stemmen si `inLanguage.message`. Når den ikke har noen, sier du `message` på engelsk i stedet. Gi aldri ett språks ord til et annet språks stemme: de ville ikke blitt forstått. En gateway som bare leser `message`, fungerer som før og snakker engelsk.

```json title="Et anrop til noen som leser tysk"
{
  "event": "call",
  "message": "This is a call from OneUptime. Your verification code is 4  8  2  9  1  3. …",
  "isSensitive": true,
  "inLanguage": {
    "language": "de",
    "message": "Dies ist ein Anruf von OneUptime. Ihr Bestätigungscode lautet 4  8  2  9  1  3. …"
  }
}
```

Språkets kode er en BCP 47-tagg, et av språkene OneUptime er skrevet på: `de`, `fr`, `es`, `it`, `pt`, `nl`, `da`, `no`, `sv`, `ru`, `ja`, `ko`, `zh-CN`, `zh-TW`, `hi`, `fa` og `ar`. `es` er spansk fra Spania, `pt` portugisisk fra Brasil, `no` norsk bokmål, `ar` moderne standardarabisk, og begge de kinesiske kodene er mandarin, med forenklede og med tradisjonelle tegn. Persisk er blant dem: Twilio har ingen persisk stemme, så gjennom Twilio er et anrop til noen som bruker OneUptime på persisk, på engelsk, men gatewayen din kan ha en. En verifiseringskode skrives siffer for siffer, med to mellomrom mellom sifrene: la stemmen din lese sifrene ett om gangen, sakte, i stedet for som et tall.

### Kontroller signaturen

Regn ut HMAC-en av forespørselens rå body før du parser den, og sammenlign den med headeren. Kontrollen er den samme som for en [egendefinert kanal](/docs/self-hosted/custom-notification-channels#kontroller-signaturen), så én verifikator holder for begge:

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

Når personen svarer under et anrop eller med et svar, sender gatewayen din en `POST`-forespørsel til den tilsvarende lenken i `actions`. Lenkene fungerer som lenkene til en egendefinert kanal: De trenger ingen API-nøkkel, hver har med seg et token som bare gjelder den ene tilkallingen og er gyldig i 7 dager, og handlingen registreres som utført av personen som ble tilkalt. Se [Handle på en tilkalling](/docs/self-hosted/custom-notification-channels#handle-på-en-tilkalling) for hver handling og svaret.

```bash title="Bekreft en tilkalling"
curl -X POST "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/acknowledge?token=…"
```

## Levering og nye forsøk

En forespørsel regnes som levert når gatewayen din svarer med en 2xx-status innen 10 sekunder. En forespørsel den ikke svarte på, eller svarte på med 408, 429 eller en 5xx-status, sendes på nytt etter 1 sekund og etter ytterligere 4 sekunder: tre forsøk i alt. Ved alle andre 4xx-statuser sendes den ikke på nytt.

SMS- eller anropsloggen, og for en vakttilkalling personens vaktlogg, sier `Sent to the SMS and call gateway (HTTP 200).` eller hvorfor meldingen ikke ble levert, aldri URL-en. En SMS vises som sendt så snart gatewayen din godtar den, og nummeret den gikk ut fra, står tomt. For at OneUptime skal vise om den nådde telefonen, slår du på **Statustilbakeringing** under **Flere felt** for leverandøren (`enableStatusCallback` i JSON-konfigurasjonen). En SMS eller en samtale har da `statusCallbackUrl`: når gatewayen din vet mer, sender den en `POST`-forespørsel dit med en JSON-body som `{"status": "delivered"}`, signert i `X-OneUptime-Signature` med signeringshemmeligheten, slik OneUptime signerer sine egne. `status` er `delivered`, `undelivered` eller `failed` for en SMS og `completed`, `busy`, `no-answer`, `voicemail` eller `failed` for en samtale, og `statusMessage` kan si hvorfor.

## Testforespørsler

**Sjekk gateway** sender en forespørsel med `event` satt til `test`, og `to`, `project`, `actions` og `inLanguage` satt til `null`. Svar på den med en 2xx-status, og send ingenting.

## Neste steg

:::cards
- [Egendefinerte varslingskanaler](/docs/self-hosted/custom-notification-channels): Tilkall folk gjennom din egen app.
- [Push-varslinger](/docs/self-hosted/push-notifications): Slå av push for hele serveren.
- [Twilio-integrasjon](/docs/self-hosted/twilio-integration): Send gjennom Twilio i stedet.
- [Tilgang til privat nettverk](/docs/self-hosted/private-network-access): Hva serveren din kan nå på ditt eget nettverk.
- [Målinger for varslingslevering](/docs/self-hosted/notification-delivery-metrics): Tell meldingene gatewayen din tar imot og avviser.
:::
