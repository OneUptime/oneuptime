# SMS- och samtalsgateway

OneUptime kan skicka sina SMS och samtal via en gateway som du driver, i stället för via Twilio. Använd den när dina regler kräver att varje meddelande går via din egen SMS- och röstleverantör, eller via ett system som granskar det innan det lämnar ditt nätverk. OneUptime skickar varje SMS och samtal till din gateway som en signerad JSON-begäran, och din gateway levererar det.

:::cards
- [Konfigurera gatewayen](#konfigurera-gatewayen): En URL och en signeringshemlighet som skapas åt dig.
- [Vad din gateway tar emot](#vad-din-gateway-tar-emot): En signerad JSON-begäran per SMS eller samtal.
- [Samtal på andra språk](#samtal-på-andra-språk): Låt varje samtal tala det språk som personen använder OneUptime på.
- [Agera på ett larm](#agera-på-ett-larm): Bekräfta, eskalera eller lös från ett samtal eller ett svar.
- [Leverans och nya försök](#leverans-och-nya-försök): Vad som händer när din gateway ligger nere.
:::

## Så fungerar det

```mermaid title="Ett SMS via din egen gateway"
flowchart TB
    OneUptime["OneUptime"]
    Gateway["Din gateway"]
    Provider["Din SMS- och<br/>röstleverantör"]
    Phone["Telefon"]
    OneUptime -->|"signerad JSON-begäran"| Gateway
    Gateway --> Provider
    Provider --> Phone
```

Gatewayen ersätter serverns eget Twilio-konto för allt som annars skulle gå via det: jourlarm, aviseringar, verifieringskoder och SMS till statussidors prenumeranter. Projekt som lägger till en egen Twilio-konfiguration på kortet **Twilio-konfiguration** under **Projektinställningar > Aviseringar > Aviseringskanaler** skickar fortfarande via den konfigurationen. Varje projekts reglage för SMS och samtal, och dess saldo där fakturering är påslagen, kontrolleras som för Twilio.

## Konfigurera gatewayen

:::steps
1. Gå i Admin Dashboard till **Inställningar > Samtal och SMS** och klicka på **Edit Provider** på kortet **SMS and Call Provider**.
2. Välj **Your own gateway** och ange **Gateway URL**. Gatewayen kan ligga i ditt privata nätverk.
3. Spara. OneUptime skapar en signeringshemlighet åt dig. Kopiera den från kortet till din gateway.
4. Klicka på **Kontrollera gateway**. Din gateway ska svara med en 2xx-status och inte skicka något.
:::

Om du vill byta hemligheten tömmer du **Signeringshemlighet** under **Fler fält** och sparar: OneUptime skapar en ny. Om du vill gå tillbaka till Twilio väljer du **Twilio** och sparar. Om sms och samtal har var sin egen leverantör under **SMS- och samtalsleverantörer** visas inte det här kortet: välj **Custom Webhook Gateway** där för vart och ett av dem.

## Vad din gateway tar emot

Varje SMS och samtal är en `POST`-begäran med en JSON-body och de här huvudena:

| Huvud | Värde |
| --- | --- |
| `Content-Type` | `application/json` |
| `X-OneUptime-Event` | `sms`, `call` eller `test` |
| `X-OneUptime-Signature` | `sha256=` följt av HMAC-SHA256 för bodyn i hex, med signeringshemligheten som nyckel |
| `User-Agent` | `OneUptime-CallAndSmsGateway/1.0` |

```json title="An on-call page by SMS"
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

| Fält | Vad det är |
| --- | --- |
| `version` | Alltid `1` för den här formen. Fält läggs bara till i den. |
| `event` | `sms`, `call` eller `test`, som i `X-OneUptime-Event`. |
| `id` | Unikt för det här meddelandet och detsamma i varje försök att leverera det: använd det för att ignorera ett meddelande du redan har skickat. |
| `sentAt` | När OneUptime skickade det, i ISO 8601. |
| `to` | Telefonnumret, i E.164-format. `null` i ett test. |
| `message` | SMS:et, eller det som samtalet säger. Ett SMS är högst 1 600 tecken, och ett samtals text högst 16 384. En längre text kortas och slutar med en notering om att resten finns i OneUptime. |
| `isSensitive` | `true` för en verifieringskod. Håll meddelandet, och det i `inLanguage`, borta från dina egna loggar. |
| `project` | Projektets `id` och `name`, eller `null` när inget projekt skickade det. |
| `actions` | För ett jourlarm de länkar som agerar på det. Annars `null`. |
| `inLanguage` | För ett samtal till någon som använder OneUptime på ett annat språk än engelska: `language`, språkets kod, och `message`, det som samtalet säger på språket. Annars `null`, och för varje SMS, som redan är på personens språk. Se [Samtal på andra språk](#samtal-på-andra-språk). |
| `statusCallbackUrl` | Dit din gateway rapporterar vad som blev av meddelandet, medan **Statusåteruppringning** är på. Utelämnas annars. Se [Leverans och nya försök](#leverans-och-nya-försök). |

Ett samtal beskrivs i stället för att skrivas som ett manus: `message` är det som samtalet säger, utan Twilios "tryck 1 för att bekräfta". Erbjud åtgärderna på ditt eget sätt, till exempel med knapptryckningar, och anropa motsvarande länk.

### Samtal på andra språk

Ett samtal till någon som använder OneUptime på ett annat språk bär sina ord två gånger: på engelska, i `message`, som varje samtal har, och på personens språk, i `inLanguage`. Din gateway väljer rösten, så OneUptime kan inte veta vilka språk den talar. När din gateway har en röst på `inLanguage.language`, låt den rösten säga `inLanguage.message`. När den inte har någon, säg `message` på engelska i stället. Ge aldrig ett språks ord till ett annat språks röst: de skulle inte förstås. En gateway som bara läser `message` fungerar som förut och talar engelska.

```json title="A call to someone who reads German"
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

Språkets kod är en BCP 47-tagg, ett av de språk som OneUptime är skrivet på: `de`, `fr`, `es`, `it`, `pt`, `nl`, `da`, `no`, `sv`, `ru`, `ja`, `ko`, `zh-CN`, `zh-TW`, `hi`, `fa` och `ar`. `es` är spanska från Spanien, `pt` portugisiska från Brasilien, `no` norskt bokmål, `ar` modern standardarabiska, och båda de kinesiska koderna är mandarin, med förenklade och med traditionella tecken. Persiska finns bland dem: Twilio har ingen persisk röst, så via Twilio är ett samtal till någon som använder OneUptime på persiska, på engelska, men din gateway kan ha en. En verifieringskod skrivs siffra för siffra, med två mellanslag mellan siffrorna: låt din röst läsa siffrorna en i taget, långsamt, i stället för som ett tal.

### Kontrollera signaturen

Beräkna HMAC för begärans råa body, innan du tolkar den, och jämför den med huvudet. Kontrollen är densamma som för en [anpassad kanal](/docs/self-hosted/custom-notification-channels#kontrollera-signaturen), så en verifierare räcker för båda:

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

## Agera på ett larm

När personen svarar under ett samtal eller med ett svar skickar din gateway en `POST`-begäran till motsvarande länk i `actions`. Länkarna fungerar som en anpassad kanals länkar: de behöver ingen API-nyckel, var och en bär en token för just det larmet, giltig i 7 dagar, och åtgärden registreras som utförd av den person som larmades. Se [Agera på ett larm](/docs/self-hosted/custom-notification-channels#agera-på-ett-larm) för varje åtgärd och svaret.

```bash title="Acknowledge a page"
curl -X POST "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/acknowledge?token=…"
```

## Leverans och nya försök

En begäran räknas som levererad när din gateway svarar med en 2xx-status inom 10 sekunder. En begäran som den inte svarade på, eller svarade på med 408, 429 eller en 5xx-status, skickas igen efter 1 sekund och efter ytterligare 4 sekunder: tre försök totalt. Vid någon annan 4xx-status skickas den inte igen.

SMS- eller samtalsloggen, och för ett jourlarm personens jourlogg, säger `Sent to the SMS and call gateway (HTTP 200).` eller varför meddelandet inte levererades, aldrig URL:en. Ett SMS visas som skickat så snart din gateway tar emot det, och numret det skickades från lämnas tomt. För att OneUptime ska visa om det nådde telefonen slår du på **Statusåteruppringning** under **Fler fält** för leverantören (`enableStatusCallback` i dess JSON-konfiguration). Ett SMS eller samtal har då `statusCallbackUrl`: när din gateway vet mer skickar den en `POST`-begäran dit med en JSON-body som `{"status": "delivered"}`, signerad i `X-OneUptime-Signature` med signeringshemligheten, så som OneUptime signerar sina egna. `status` är `delivered`, `undelivered` eller `failed` för ett SMS och `completed`, `busy`, `no-answer`, `voicemail` eller `failed` för ett samtal, och `statusMessage` kan säga varför.

## Testbegäranden

**Kontrollera gateway** skickar en begäran med `event` satt till `test`, och `to`, `project`, `actions` och `inLanguage` satta till `null`. Svara på den med en 2xx-status och skicka ingenting.

## Nästa steg

:::cards
- [Anpassade aviseringskanaler](/docs/self-hosted/custom-notification-channels): Larma personer via din egen app.
- [Push-aviseringar](/docs/self-hosted/push-notifications): Stäng av push för hela servern.
- [Twilio-integration](/docs/self-hosted/twilio-integration): Skicka via Twilio i stället.
- [Åtkomst till privat nätverk](/docs/self-hosted/private-network-access): Vad din server får nå i ditt eget nätverk.
- [Mätvärden för aviseringsleverans](/docs/self-hosted/notification-delivery-metrics): Räkna de meddelanden som din gateway tar emot och avvisar.
:::
