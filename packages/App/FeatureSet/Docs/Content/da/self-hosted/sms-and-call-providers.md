# SMS- og opkaldsudbydere

OneUptime understøtter 13 indbyggede SMS- og taleopkaldsudbydere på tværs af offentlige cloud-CPaaS-platforme, hyperscalers og air-gapped on-premises infrastruktur. Du kan konfigurere forskellige udbydere til SMS og taleopkald både på globalt serverniveau og pr. projekt.

:::cards
- [Understøttede udbydere](#understøttede-udbydere): Sammenlign kanaler, interaktiv DTMF, politikker for indgående opkald og parathed til air-gap.
- [Kombineret routing](#kombineret-routing): Kombiner enhver SMS-udbyder med enhver taleudbyder globalt eller pr. projekt.
- [Konfigurer i dashboardet](#konfigurer-i-dashboardet): Angiv serverstandarder eller udbyderoplysninger pr. projekt.
- [Miljø- og Helm-tilsidesættelser](#miljø-og-helm-tilsidesættelser): Administrer udbyderrouting som kode med Docker Compose eller Helm.
- [Air-gapped SMS og opkald](/docs/self-hosted/air-gapped-sms-and-calls): Kør alarmering helt uden internetadgang ved hjælp af SMPP, SNPP, mobilmodemer eller SIP.
:::

## Kombineret routing

SMS-levering og levering af taleopkald afgøres uafhængigt ved hver advarsel, vagttilkald, telefonbekræftelse og statussidenotifikation. For eksempel kan en installation sende SMS via en intern SMPP-SMSC eller Amazon SNS, mens den foretager interaktive taleopkald via Telnyx, AWS End User Messaging eller den offline SIP Voice Gateway.

```mermaid title="Uafhængig routing af SMS- og taleudbydere"
flowchart TB
    Alert["OneUptime-notifikation"]
    SmsPath["SMS-kanal"]
    CallPath["Taleopkaldskanal"]
    SmsProv["SMS-udbyder<br/>Twilio, AWS, SMPP, SNPP"]
    CallProv["Taleudbyder<br/>Twilio, Telnyx og<br/>SIP Gateway"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

Opløsningsrækkefølge for hver kanal:

1. Projekttilsidesættelse konfigureret under **Projektindstillinger > Notifikationer > Notifikationskanaler**, som matcher kanalen (**Opkald og SMS**, **Kun SMS** eller **Kun opkald**).
2. Global miljøtilsidesættelse (`GLOBAL_SMS_PROVIDER` eller `GLOBAL_CALL_PROVIDER`).
3. Global serverkonfiguration gemt under **Admin Dashboard > Indstillinger > Opkald og SMS**.

## Understøttede udbydere

| Udbyder | SMS | Taleopkald | Interaktiv DTMF | Indgående opkald | Klar til air-gap |
| --- | --- | --- | --- | --- | --- |
| Twilio | Ja | Ja | Ja | Ja | Nej |
| AWS End User Messaging | Ja | Ja | Nej | Nej | GovCloud / VPC |
| Amazon SNS | Ja | Nej | Nej | Nej | GovCloud / VPC |
| Telnyx | Ja | Ja | Ja | Ja | Nej |
| Vonage | Ja | Ja | Ja | Ja | Nej |
| Plivo | Ja | Ja | Ja | Ja | Nej |
| Azure Communication Services | Ja | Ja | Ja | Nej | Azure Gov |
| Sinch | Ja | Ja | Ja | Nej | Regional EU/US/AU/BR/CA |
| HTTP-skabelon (SMSEagle / Teltonika / Brugerdefineret) | Ja | Ja | Brugerdefineret | Nej | Ja |
| Indbygget SMPP v3.4 | Ja | Nej | Nej | Nej | Ja |
| Indbygget SNPP (RFC 1861) | Ja | Nej | Nej | Nej | Ja |
| SIP Voice Gateway | Nej | Ja | Ja | Ja | Ja |
| Brugerdefineret SMS- og opkaldsgateway | Ja | Ja | Via handlings-URL'er | Nej | Ja |

## Konfigurer i dashboardet

:::steps
### Åbn globale indstillinger
Åbn **Indstillinger > Opkald og SMS** i Admin Dashboard.

### Vælg SMS-udbyderen
Vælg kortet **SMS-udbyder**, vælg din udbyder, indtast forbindelsesoplysninger og legitimationsoplysninger, og klik på **Gem**. Hemmelige felter krypteres i hvile og returneres aldrig i API-svar.

### Vælg taleopkaldsudbyderen
Vælg kortet **Opkaldsudbyder**, vælg enten den samme udbyder eller en anden taleudbyder, indtast legitimationsoplysningerne, og klik på **Gem**.

### Test levering
Brug **Send test-SMS** og **Foretag testopkald** på siden for at bekræfte end-to-end-levering, før du leder produktionsvagtplaner gennem udbyderen.
:::

### Tilsidesættelser pr. projekt

Projekter kan medbringe deres egne legitimationsoplysninger til SMS- eller taleudbydere uden at påvirke andre projekter på samme server. Åbn **Projektindstillinger > Notifikationer > Notifikationskanaler**, tilføj en udbyderkonfiguration, og sæt **Brug til** til **Kun SMS**, **Kun opkald** eller **Opkald og SMS**. En gemt legitimation sendes kun til den adresse, den blev indtastet for: ændres adressen, skal den indtastes igen.

## Miljø- og Helm-tilsidesættelser

Ved GitOps-, Terraform- eller Kubernetes-installationer, der gemmer legitimationsoplysninger i Secrets i stedet for i PostgreSQL, kan du indstille `GLOBAL_SMS_PROVIDER` og `GLOBAL_CALL_PROVIDER` uafhængigt af hinanden. Mens en af dem er angivet, viser Admin Dashboard den udbyder, den nævner, og hvad der eventuelt er galt med udbyderens indstillinger. Udbyderen ændres ikke der: ret variablen, og genstart OneUptime.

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

Gyldige værdier for `GLOBAL_SMS_PROVIDER`: `twilio`, `gateway`, `http-template`, `smpp`, `snpp`, `aws-end-user-messaging`, `aws-sns`, `telnyx`, `vonage`, `plivo`, `azure-acs` og `sinch`.

Gyldige værdier for `GLOBAL_CALL_PROVIDER`: `twilio`, `gateway`, `http-template`, `aws-end-user-messaging`, `telnyx`, `vonage`, `plivo`, `azure-acs`, `sinch` og `sip-voice-gateway`.

> [!NOTE]
> I Helm-chartet gemmes inline-værdierne `smsProvider.secretsJson` og `callProvider.secretsJson` i Secret-ressourcen `<release>-integrations` og injiceres via `secretKeyRef` i stedet for almindelige miljøvariabler på pod'en. I produktionsklynger bør du angive et eksternt administreret Secret med `existingSecret.name`.

### Godkendelse med OAuth 2.0 og tokenudveksling for HTTP-skabeloner

Til suveræne eller regulerede REST-gateways til SMS og taleopkald, der kræver kortlivede tokens (såsom `client_credentials` i OAuth 2.0 hos **Keycloak** eller login-tokens fra **Wazo `wazo-auth`**), angiver du `tokenAuthMode` (`oauth2-client-credentials` eller `custom-login`), `tokenUrl`, `oauth2ClientId` / `oauth2ClientSecret`, `tokenResponseJsonPath` og `tokenHeaderName` under **Avanceret** hos udbyderen **HTTP-skabelon**. Se [Air-gapped SMS og opkald](/docs/self-hosted/air-gapped-sms-and-calls#godkendelse-med-oauth2-og-tokenudveksling-http-skabelon) for komplette JSON-eksempler.

## Leveringscallbacks

Cloud- og lokale udbydere rapporterer asynkron leveringsstatus og interaktive tastetryk tilbage til OneUptime via signerede webhook-endpoints:

| Udbyder | SMS-callbacksti | Tale-callbacksti |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | Konfigureret via Event Destination |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| SIP Voice Gateway | Ikke relevant | `/notification/call/sip-status-callback/<id>/<token>` |

For **AWS End User Messaging / SNS** og **Azure Communication Services** laver OneUptime automatisk hemmeligheden til leveringsrapporter (`<token>`), når du gemmer udbyderen (eller du kan angive din egen **Hemmelighed til leveringsrapporter** under **Avanceret**). Åbn den gemte udbyders indstillinger for at kopiere den færdige callback-URL, eller angiv `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) i `GLOBAL_SMS_PROVIDER_SECRETS_JSON`.

Admin Dashboard læser disse rapporter for serverens egen udbyder. Når fem SMS'er inden for en time, til tre eller flere numre, ikke blev leveret, selv om udbyderen tog imod dem, siger den, at SMS fejler, indtil en SMS fra det samme nummer bliver leveret. Opkald, der ikke kunne forbindes, tæller på samme måde. For Twilio tæller fejlkoden også: se [Test levering og callbacks hver for sig](/docs/self-hosted/twilio-integration#4-test-levering-og-callbacks-hver-for-sig).

## Næste trin

:::cards
- [Air-gapped SMS og opkald](/docs/self-hosted/air-gapped-sms-and-calls): Udrul SMS, personsøgere og lokale SIP-taleopkald uden internetforbindelse.
- [Twilio-integration](/docs/self-hosted/twilio-integration): Konfigurer Twilio-konti, stemmer og telefonnumre.
- [SMS- og opkaldsgateway](/docs/self-hosted/sms-and-call-gateway): Tilslut en brugerdefineret JSON-webhookgateway.
- [Metrikker for notifikationslevering](/docs/self-hosted/notification-delivery-metrics): Overvåg leveringsforsinkelse og succesrater pr. udbyder.
:::
