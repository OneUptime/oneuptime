# SMS- en belproviders

OneUptime ondersteunt 13 native sms- en spraakoproepproviders voor openbare cloud-CPaaS-platforms, hyperscalers en air-gapped on-premises infrastructuur. U kunt zowel op globaal serverniveau als per project een andere provider configureren voor sms en voor spraakoproepen.

:::cards
- [Ondersteunde providers](#ondersteunde-providers): Vergelijk kanalen, interactieve DTMF, beleid voor inkomende oproepen en geschiktheid voor air-gapped omgevingen.
- [Gecombineerde routering](#gecombineerde-routering): Combineer elke sms-provider met elke spraakprovider, globaal of per project.
- [Configureren in het dashboard](#configureren-in-het-dashboard): Stel serverstandaarden of providerinloggegevens per project in.
- [Omgevings- en Helm-overschrijvingen](#omgevings-en-helm-overschrijvingen): Beheer providerroutering als code met Docker Compose of Helm.
- [Air-gapped SMS en oproepen](/docs/self-hosted/air-gapped-sms-and-calls): Verstuur meldingen zonder internettoegang via SMPP, SNPP, mobiele modems of SIP.
:::

## Gecombineerde routering

Sms-aflevering en aflevering van spraakoproepen worden onafhankelijk bepaald bij elke melding, dienstmelding, telefoonverificatie en statuspaginamelding. Een implementatie kan bijvoorbeeld sms-berichten versturen via een interne SMPP-SMSC of Amazon SNS, terwijl interactieve spraakoproepen plaatsvinden via Telnyx, AWS End User Messaging of de offline SIP Voice Gateway.

```mermaid title="Onafhankelijke routering van sms- en spraakproviders"
flowchart TB
    Alert["OneUptime-melding"]
    SmsPath["Sms-kanaal"]
    CallPath["Spraakoproepkanaal"]
    SmsProv["Sms-provider<br/>Twilio, AWS, SMPP, SNPP"]
    CallProv["Spraakprovider<br/>Twilio, Telnyx en<br/>SIP Gateway"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

Volgorde van bepaling voor elk kanaal:

1. Projectoverschrijving geconfigureerd onder **Projectinstellingen > Meldingen > Meldingskanalen** die overeenkomt met het kanaal (**Oproepen en sms**, **Alleen sms** of **Alleen oproepen**).
2. Globale omgevingsoverschrijving (`GLOBAL_SMS_PROVIDER` of `GLOBAL_CALL_PROVIDER`).
3. Globale serverconfiguratie opgeslagen in **Admin Dashboard > Instellingen > Oproep en sms**.

## Ondersteunde providers

| Provider | Sms | Spraakoproepen | Interactieve DTMF | Inkomende oproepen | Geschikt voor air-gap |
| --- | --- | --- | --- | --- | --- |
| Twilio | Ja | Ja | Ja | Ja | Nee |
| AWS End User Messaging | Ja | Ja | Nee | Nee | GovCloud / VPC |
| Amazon SNS | Ja | Nee | Nee | Nee | GovCloud / VPC |
| Telnyx | Ja | Ja | Ja | Ja | Nee |
| Vonage | Ja | Ja | Ja | Ja | Nee |
| Plivo | Ja | Ja | Ja | Ja | Nee |
| Azure Communication Services | Ja | Ja | Ja | Nee | Azure Gov |
| Sinch | Ja | Ja | Ja | Nee | Regionaal EU/VS/AU/BR/CA |
| HTTP-sjabloon (SMSEagle / Teltonika / Aangepast) | Ja | Ja | Aangepast | Nee | Ja |
| Native SMPP v3.4 | Ja | Nee | Nee | Nee | Ja |
| Native SNPP (RFC 1861) | Ja | Nee | Nee | Nee | Ja |
| SIP Voice Gateway | Nee | Ja | Ja | Ja | Ja |
| Aangepaste sms- en belgateway | Ja | Ja | Via actie-URL's | Nee | Ja |

## Configureren in het dashboard

:::steps
### Globale instellingen openen
Open in het Admin Dashboard **Instellingen > Oproep en sms**.

### De sms-provider kiezen
Selecteer de kaart **Sms-provider**, kies uw provider, vul de verbindingsgegevens en inloggegevens in en klik op **Opslaan**. Geheime velden worden versleuteld opgeslagen en nooit teruggegeven in API-antwoorden.

### De spraakprovider kiezen
Selecteer de kaart **Oproepprovider**, kies dezelfde provider of een andere spraakprovider, vul de inloggegevens in en klik op **Opslaan**.

### Aflevering testen
Gebruik **Test-sms verzenden** en **Testoproep uitvoeren** op de pagina om de end-to-end-aflevering te bevestigen voordat u bereikbaarheidsroosters voor productie routeert.
:::

### Overschrijvingen per project

Projecten kunnen hun eigen inloggegevens voor sms- of spraakproviders gebruiken zonder andere projecten op dezelfde server te beïnvloeden. Open **Projectinstellingen > Meldingen > Meldingskanalen**, voeg een providerconfiguratie toe en stel **Gebruiken voor** in op **Alleen sms**, **Alleen oproepen** of **Oproepen en sms**. Opgeslagen inloggegevens worden alleen verstuurd naar het adres waarvoor ze zijn ingevoerd: bij het wijzigen van het adres wordt er opnieuw om gevraagd.

## Omgevings- en Helm-overschrijvingen

Voor GitOps-, Terraform- of Kubernetes-implementaties die inloggegevens opslaan in Secrets in plaats van PostgreSQL, stelt u `GLOBAL_SMS_PROVIDER` en `GLOBAL_CALL_PROVIDER` onafhankelijk in. Zolang een van beide is ingesteld, toont het Admin Dashboard de provider die deze noemt en wat er mis is met de instellingen ervan. De provider wordt daar niet gewijzigd: wijzig de variabele en herstart OneUptime.

:::tabs
@tab Docker Compose
```bash title="config.env"
GLOBAL_SMS_PROVIDER=aws-sns
GLOBAL_SMS_PROVIDER_CONFIG_JSON='{"region":"us-east-1","authenticationType":"Server IAM Role","smsType":"Transactional"}'

GLOBAL_CALL_PROVIDER=telnyx
GLOBAL_CALL_PROVIDER_CONFIG_JSON='{"fromNumber":"+14155550100","connectionId":"123456789"}'
GLOBAL_CALL_PROVIDER_SECRETS_JSON='{"apiKey":"KEY...","publicKey":"..."}'
```
@tab Kubernetes
```yaml title="values.yaml"
smsProvider:
  provider: "aws-sns"
  configJson: '{"region":"us-east-1","authenticationType":"Server IAM Role","smsType":"Transactional"}'

callProvider:
  provider: "telnyx"
  configJson: '{"fromNumber":"+14155550100","connectionId":"123456789"}'
  existingSecret:
    name: oneuptime-call-provider-secret
    secretsKey: secretsJson
```
:::

Geldige waarden voor `GLOBAL_SMS_PROVIDER`: `twilio`, `gateway`, `http-template`, `smpp`, `snpp`, `aws-end-user-messaging`, `aws-sns`, `telnyx`, `vonage`, `plivo`, `azure-acs` en `sinch`.

Geldige waarden voor `GLOBAL_CALL_PROVIDER`: `twilio`, `gateway`, `http-template`, `aws-end-user-messaging`, `telnyx`, `vonage`, `plivo`, `azure-acs`, `sinch` en `sip-voice-gateway`.

> [!NOTE]
> In de Helm-chart worden inline waarden voor `smsProvider.secretsJson` en `callProvider.secretsJson` opgeslagen in het Secret `<release>-integrations` en via `secretKeyRef` geïnjecteerd in plaats van als gewone omgevingsvariabelen in de pod. Geef voor productieclusters een extern beheerd Secret op met `existingSecret.name`.

### Authenticatie met OAuth 2.0 en tokenuitwisseling voor HTTP-sjablonen

Voor soevereine of gereguleerde REST-gateways voor sms en spraakoproepen die kortlevende tokens eisen (zoals `client_credentials` van OAuth 2.0 bij **Keycloak** of inlogtokens van **Wazo `wazo-auth`**), stelt u `tokenAuthMode` (`oauth2-client-credentials` of `custom-login`), `tokenUrl`, `oauth2ClientId` / `oauth2ClientSecret`, `tokenResponseJsonPath` en `tokenHeaderName` in onder **Geavanceerd** bij de provider **HTTP-sjabloon**. Zie [Air-gapped SMS en oproepen](/docs/self-hosted/air-gapped-sms-and-calls#authenticatie-met-oauth2-en-tokenuitwisseling-http-sjabloon) voor volledige JSON-voorbeelden.

## Afleveringscallbacks

Cloud- en lokale providers rapporteren asynchrone afleverstatussen en interactieve toetsaanslagen terug aan OneUptime via ondertekende webhook-endpoints:

| Provider | Sms-callbackpad | Spraak-callbackpad |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | Geconfigureerd via Event Destination |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| SIP Voice Gateway | Niet van toepassing | `/notification/call/sip-status-callback/<id>/<token>` |

Voor **AWS End User Messaging / SNS** en **Azure Communication Services** maakt OneUptime het geheim voor bezorgrapporten (`<token>`) automatisch aan wanneer u de provider opslaat (of u stelt onder **Geavanceerd** een eigen **Geheim voor bezorgrapporten** in). Open de instellingen van de opgeslagen provider om de kant-en-klare callback-URL te kopiëren, of geef `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) door in `GLOBAL_SMS_PROVIDER_SECRETS_JSON`.

Het Admin Dashboard leest deze meldingen voor de eigen provider van de server. Zijn er binnen een uur vijf sms'en naar drie of meer nummers niet afgeleverd, hoewel de provider ze heeft aangenomen, dan zegt het dat sms mislukt, totdat een sms van hetzelfde nummer is afgeleverd. Oproepen die niet tot stand kwamen, tellen op dezelfde manier mee. Bij Twilio telt ook de foutcode: zie [Test aflevering en callbacks afzonderlijk](/docs/self-hosted/twilio-integration#4-test-aflevering-en-callbacks-afzonderlijk).

## Volgende stappen

:::cards
- [Air-gapped SMS en oproepen](/docs/self-hosted/air-gapped-sms-and-calls): Zet sms, pagers en lokale SIP-spraakoproepen in zonder internettoegang.
- [Twilio-integratie](/docs/self-hosted/twilio-integration): Configureer Twilio-accounts, stemmen en telefoonnummers.
- [Sms- en belgateway](/docs/self-hosted/sms-and-call-gateway): Koppel een aangepaste JSON-webhookgateway.
- [Metrics voor de bezorging van meldingen](/docs/self-hosted/notification-delivery-metrics): Monitor de afleverlatentie en het slagingspercentage per provider.
:::
