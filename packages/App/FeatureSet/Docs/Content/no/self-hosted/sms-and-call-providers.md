# SMS- og anropsleverandører

OneUptime støtter 13 innebygde leverandører for SMS og taleanrop på tvers av offentlige skybaserte CPaaS-plattformer, hyperskalere og lokal air-gapped infrastruktur. Du kan konfigurere én leverandør for SMS og en annen for taleanrop både globalt på servernivå og per prosjekt.

:::cards
- [Støttede leverandører](#støttede-leverandører): Sammenlign kanaler, interaktiv DTMF, policyer for innkommende anrop og klargjøring for air-gap.
- [Kombinert ruting](#kombinert-ruting): Kombiner hvilken som helst SMS-leverandør med hvilken som helst taleleverandør globalt eller per prosjekt.
- [Konfigurer i dashbordet](#konfigurer-i-dashbordet): Angi serverstandarder eller leverandørpålogging per prosjekt.
- [Miljø- og Helm-overstyringer](#miljø-og-helm-overstyringer): Administrer leverandørruting som kode med Docker Compose eller Helm.
- [Air-gapped SMS og anrop](/docs/self-hosted/air-gapped-sms-and-calls): Kjør varsling helt uten internettilgang med SMPP, SNPP, mobilmodemer eller SIP.
:::

## Kombinert ruting

Levering av SMS og levering av taleanrop avgjøres uavhengig for hvert varsel, vakttilkalling, telefonbekreftelse og varsling på statussider. En installasjon kan for eksempel sende SMS over en intern SMPP-SMSC eller Amazon SNS, samtidig som den ringer interaktive taleanrop gjennom Telnyx, AWS End User Messaging eller den offline SIP Voice Gateway.

```mermaid title="Uavhengig ruting av SMS- og taleleverandører"
flowchart TB
    Alert["OneUptime-varsling"]
    SmsPath["SMS-kanal"]
    CallPath["Taleanropskanal"]
    SmsProv["SMS-leverandør<br/>Twilio, AWS, SMPP, SNPP"]
    CallProv["Taleleverandør<br/>Twilio, Telnyx og<br/>SIP Gateway"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

Prioriteringsrekkefølge for hver kanal:

1. Prosjektoverstyring konfigurert under **Prosjektinnstillinger > Varslinger > Varslingskanaler** som samsvarer med kanalen (**Anrop og SMS**, **Bare SMS** eller **Bare anrop**).
2. Global miljøoverstyring (`GLOBAL_SMS_PROVIDER` eller `GLOBAL_CALL_PROVIDER`).
3. Global serverkonfigurasjon lagret under **Admin Dashboard > Innstillinger > Anrop og SMS**.

## Støttede leverandører

| Leverandør | SMS | Taleanrop | Interaktiv DTMF | Innkommende anrop | Klar for air-gap |
| --- | --- | --- | --- | --- | --- |
| Twilio | Ja | Ja | Ja | Ja | Nei |
| AWS End User Messaging | Ja | Ja | Nei | Nei | GovCloud / VPC |
| Amazon SNS | Ja | Nei | Nei | Nei | GovCloud / VPC |
| Telnyx | Ja | Ja | Ja | Ja | Nei |
| Vonage | Ja | Ja | Ja | Ja | Nei |
| Plivo | Ja | Ja | Ja | Ja | Nei |
| Azure Communication Services | Ja | Ja | Ja | Nei | Azure Gov |
| Sinch | Ja | Ja | Ja | Nei | Regional EU/US/AU/BR/CA |
| HTTP-mal (SMSEagle / Teltonika / Egendefinert) | Ja | Ja | Egendefinert | Nei | Ja |
| Innebygd SMPP v3.4 | Ja | Nei | Nei | Nei | Ja |
| Innebygd SNPP (RFC 1861) | Ja | Nei | Nei | Nei | Ja |
| SIP Voice Gateway | Nei | Ja | Ja | Ja | Ja |
| Egendefinert SMS- og anropsgateway | Ja | Ja | Via handlings-URL-er | Nei | Ja |

## Konfigurer i dashbordet

:::steps
### Åpne globale innstillinger
I Admin Dashboard åpner du **Innstillinger > Anrop og SMS**.

### Velg SMS-leverandøren
Velg kortet **SMS-leverandør**, velg leverandøren din, skriv inn tilkoblingsdetaljer og påloggingsinformasjon, og klikk på **Lagre**. Hemmelige felt krypteres i hvile og returneres aldri i API-svar.

### Velg taleanropsleverandøren
Velg kortet **Anropsleverandør**, velg enten den samme leverandøren eller en annen taleleverandør, skriv inn påloggingsinformasjonen, og klikk på **Lagre**.

### Test levering
Bruk **Send test-SMS** og **Foreta testanrop** på siden for å bekrefte ende-til-ende-levering før du ruter vaktplaner i produksjon.
:::

### Overstyringer per prosjekt

Prosjekter kan bruke sin egen påloggingsinformasjon for SMS- eller taleleverandører uten å påvirke andre prosjekter på samme server. Åpne **Prosjektinnstillinger > Varslinger > Varslingskanaler**, legg til en leverandørkonfigurasjon, og sett **Bruk til** til **Bare SMS**, **Bare anrop** eller **Anrop og SMS**. En lagret legitimasjon sendes bare til adressen den ble oppgitt for: endres adressen, må den oppgis på nytt.

## Miljø- og Helm-overstyringer

For GitOps-, Terraform- eller Kubernetes-distribusjoner som lagrer påloggingsinformasjon i Secrets i stedet for i PostgreSQL, angir du `GLOBAL_SMS_PROVIDER` og `GLOBAL_CALL_PROVIDER` uavhengig av hverandre. Mens en av dem er angitt, viser Admin Dashboard leverandøren den nevner, og hva som eventuelt er galt med leverandørens innstillinger. Leverandøren endres ikke der: endre variabelen og start OneUptime på nytt.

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

Gyldige verdier for `GLOBAL_SMS_PROVIDER`: `twilio`, `gateway`, `http-template`, `smpp`, `snpp`, `aws-end-user-messaging`, `aws-sns`, `telnyx`, `vonage`, `plivo`, `azure-acs` og `sinch`.

Gyldige verdier for `GLOBAL_CALL_PROVIDER`: `twilio`, `gateway`, `http-template`, `aws-end-user-messaging`, `telnyx`, `vonage`, `plivo`, `azure-acs`, `sinch` og `sip-voice-gateway`.

> [!NOTE]
> I Helm-chartet lagres innebygde verdier for `smsProvider.secretsJson` og `callProvider.secretsJson` i Secret-ressursen `<release>-integrations` og injiseres via `secretKeyRef` i stedet for vanlige miljøvariabler i pod-en. For produksjonsklynger bør du oppgi et eksternt administrert Secret med `existingSecret.name`.

### Autentisering med OAuth 2.0 og tokenutveksling for HTTP-maler

For suverene eller regulerte REST-gatewayer for SMS og taleanrop som krever kortlivede tokener (som `client_credentials` i OAuth 2.0 hos **Keycloak** eller innloggingstokener fra **Wazo `wazo-auth`**), angir du `tokenAuthMode` (`oauth2-client-credentials` eller `custom-login`), `tokenUrl`, `oauth2ClientId` / `oauth2ClientSecret`, `tokenResponseJsonPath` og `tokenHeaderName` under **Avansert** hos leverandøren **HTTP-mal**. Se [Air-gapped SMS og anrop](/docs/self-hosted/air-gapped-sms-and-calls#autentisering-med-oauth2-og-tokenutveksling-http-mal) for fullstendige JSON-eksempler.

## Leveringstilbakekall

Skybaserte og lokale leverandører rapporterer asynkron leveringsstatus og interaktive tastetrykk tilbake til OneUptime ved hjelp av signerte webhook-endepunkter:

| Leverandør | SMS-tilbakekallssti | Tale-tilbakekallssti |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | Konfigurert via Event Destination |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| SIP Voice Gateway | Ikke aktuelt | `/notification/call/sip-status-callback/<id>/<token>` |

For **AWS End User Messaging / SNS** og **Azure Communication Services** lager OneUptime hemmeligheten for leveringsrapporter (`<token>`) automatisk når du lagrer leverandøren (eller du kan angi din egen **Hemmelighet for leveringsrapporter** under **Avansert**). Åpne innstillingene til den lagrede leverandøren for å kopiere den ferdige tilbakekalls-URL-en, eller oppgi `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) i `GLOBAL_SMS_PROVIDER_SECRETS_JSON`.

Admin Dashboard leser disse rapportene for serverens egen leverandør. Når fem SMS-er innen en time, til tre eller flere numre, ikke ble levert selv om leverandøren godtok dem, sier den at SMS feiler, til en SMS fra det samme nummeret blir levert. Anrop som ikke kunne kobles til, teller på samme måte. For Twilio teller feilkoden også: se [Test levering og tilbakekall hver for seg](/docs/self-hosted/twilio-integration#4-test-levering-og-tilbakekall-hver-for-seg).

## Neste steg

:::cards
- [Air-gapped SMS og anrop](/docs/self-hosted/air-gapped-sms-and-calls): Rull ut SMS, personsøkere og lokale SIP-taleanrop helt uten internett.
- [Twilio-integrasjon](/docs/self-hosted/twilio-integration): Konfigurer Twilio-kontoer, stemmer og telefonnumre.
- [SMS- og anropsgateway](/docs/self-hosted/sms-and-call-gateway): Koble til en egendefinert JSON-webhookgateway.
- [Målinger for varslingslevering](/docs/self-hosted/notification-delivery-metrics): Overvåk leveringsforsinkelse og suksessrate per leverandør.
:::
