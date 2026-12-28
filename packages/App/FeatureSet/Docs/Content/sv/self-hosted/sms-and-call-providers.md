# SMS- och samtalsleverantörer

OneUptime har inbyggt stöd för 13 SMS- och röstsamtalsleverantörer över publika CPaaS-plattformar i molnet, hyperscalers och air-gapped lokal infrastruktur. Du kan konfigurera olika leverantörer för SMS och för röstsamtal, både globalt på servernivå och per projekt.

:::cards
- [Leverantörer som stöds](#leverantörer-som-stöds): Jämför kanaler, interaktiv DTMF, policyer för inkommande samtal och stöd för air-gapped drift.
- [Kombinerad dirigering](#kombinerad-dirigering): Para ihop valfri SMS-leverantör med valfri röstleverantör globalt eller per projekt.
- [Konfigurera i dashboarden](#konfigurera-i-dashboarden): Ange serverstandarder eller leverantörsuppgifter per projekt.
- [Åsidosättningar via miljövariabler och Helm](#åsidosättningar-via-miljövariabler-och-helm): Hantera leverantörsdirigering som kod med Docker Compose eller Helm.
- [Air-gapped SMS och samtal](/docs/self-hosted/air-gapped-sms-and-calls): Kör larm utan internetåtkomst med SMPP, SNPP, mobilmodem eller SIP.
:::

## Kombinerad dirigering

SMS-leverans och röstsamtalsleverans avgörs oberoende av varandra för varje larm, jouravisering, telefonverifiering och avisering från statussidor. En driftsättning kan till exempel skicka SMS via en intern SMPP SMSC eller Amazon SNS och samtidigt ringa interaktiva röstsamtal via Telnyx, AWS End User Messaging eller den lokala SIP Voice Gateway.

```mermaid title="Oberoende dirigering av SMS- och röstleverantörer"
flowchart TB
    Alert["OneUptime-avisering"]
    SmsPath["SMS-kanal"]
    CallPath["Röstsamtalskanal"]
    SmsProv["SMS-leverantör<br/>Twilio, AWS<br/>SMPP, SNPP"]
    CallProv["Röstleverantör<br/>Twilio, Telnyx<br/>SIP-gateway"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

Prioritetsordning för varje kanal:

1. Projektåsidosättning konfigurerad under **Projektinställningar > Aviseringar > Aviseringskanaler** som matchar kanalen (**Samtal och SMS**, **Endast SMS** eller **Endast samtal**).
2. Global miljöåsidosättning (`GLOBAL_SMS_PROVIDER` eller `GLOBAL_CALL_PROVIDER`).
3. Global serverkonfiguration sparad under **Admin Dashboard > Inställningar > Samtal och SMS**.

## Leverantörer som stöds

| Leverantör | SMS | Röstsamtal | Interaktiv DTMF | Inkommande samtal | Redo för air-gapped |
| --- | --- | --- | --- | --- | --- |
| Twilio | Ja | Ja | Ja | Ja | Nej |
| AWS End User Messaging | Ja | Ja | Nej | Nej | GovCloud / VPC |
| Amazon SNS | Ja | Nej | Nej | Nej | GovCloud / VPC |
| Telnyx | Ja | Ja | Ja | Ja | Nej |
| Vonage | Ja | Ja | Ja | Ja | Nej |
| Plivo | Ja | Ja | Ja | Ja | Nej |
| Azure Communication Services | Ja | Ja | Ja | Nej | Azure Gov |
| Sinch | Ja | Ja | Ja | Nej | Regional EU/US/AU/BR/CA |
| HTTP-mall (SMSEagle / Teltonika / anpassad) | Ja | Ja | Anpassad | Nej | Ja |
| Inbyggd SMPP v3.4 | Ja | Nej | Nej | Nej | Ja |
| Inbyggd SNPP (RFC 1861) | Ja | Nej | Nej | Nej | Ja |
| SIP Voice Gateway | Nej | Ja | Ja | Ja | Ja |
| Anpassad SMS- och samtalsgateway | Ja | Ja | Via åtgärds-URL:er | Nej | Ja |

## Konfigurera i dashboarden

:::steps
### Öppna globala inställningar
I Admin Dashboard öppnar du **Inställningar > Samtal och SMS**.

### Välj SMS-leverantör
Välj kortet **SMS-leverantör**, välj din leverantör, fyll i anslutningsuppgifter och autentiseringsuppgifter och klicka på **Spara**. Hemliga fält krypteras i vila och returneras aldrig i API-svar.

### Välj röstsamtalsleverantör
Välj kortet **Samtalsleverantör** och välj antingen samma leverantör eller en annan röstleverantör, fyll i autentiseringsuppgifterna och klicka på **Spara**.

### Testa leveransen
Använd **Skicka test-SMS** och **Ring testsamtal** på sidan för att bekräfta leverans hela vägen innan du dirigerar jourscheman i produktion.
:::

### Åsidosättningar per projekt

Projekt kan använda egna uppgifter för SMS- eller röstleverantörer utan att påverka andra projekt på samma server. Öppna **Projektinställningar > Aviseringar > Aviseringskanaler**, lägg till en leverantörskonfiguration och ställ in **Använd för** på **Endast SMS**, **Endast samtal** eller **Samtal och SMS**. En sparad inloggningsuppgift skickas bara till den adress den angavs för: ändras adressen måste den anges igen.

## Åsidosättningar via miljövariabler och Helm

För GitOps-, Terraform- eller Kubernetes-driftsättningar som lagrar autentiseringsuppgifter i Secrets i stället för PostgreSQL anger du `GLOBAL_SMS_PROVIDER` och `GLOBAL_CALL_PROVIDER` var för sig. Medan en av dem är angiven visar Admin Dashboard leverantören som den anger och vad som eventuellt är fel med leverantörens inställningar. Leverantören ändras inte där: ändra variabeln och starta om OneUptime.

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

Giltiga värden för `GLOBAL_SMS_PROVIDER`: `twilio`, `gateway`, `http-template`, `smpp`, `snpp`, `aws-end-user-messaging`, `aws-sns`, `telnyx`, `vonage`, `plivo`, `azure-acs` och `sinch`.

Giltiga värden för `GLOBAL_CALL_PROVIDER`: `twilio`, `gateway`, `http-template`, `aws-end-user-messaging`, `telnyx`, `vonage`, `plivo`, `azure-acs`, `sinch` och `sip-voice-gateway`.

> [!NOTE]
> I Helm-diagrammet lagras inline-värden för `smsProvider.secretsJson` och `callProvider.secretsJson` i hemligheten `<release>-integrations` och injiceras via `secretKeyRef` i stället för vanliga miljövariabler i podden. För produktionskluster bör du ange en externt hanterad Secret med `existingSecret.name`.

### OAuth 2.0 and Token-Exchange Authentication for HTTP Templates

For sovereign or regulated REST SMS and voice gateways that require short-lived tokens (such as **Keycloak** OAuth 2.0 `client_credentials` or **Wazo `wazo-auth`** login tokens), configure `tokenAuthMode` (`oauth2-client-credentials` or `custom-login`), `tokenUrl`, `oauth2ClientId` / `oauth2ClientSecret`, `tokenResponseJsonPath`, and `tokenHeaderName` under **Advanced** on the **HTTP Template** provider. See [Air-Gapped SMS and Voice Calls](/docs/self-hosted/air-gapped-sms-and-calls#oauth2-and-token-exchange-authentication-http-template) for complete JSON examples.

## Leveransåteranrop

Molnleverantörer och lokala leverantörer rapporterar asynkron leveransstatus och interaktiva knapptryckningar tillbaka till OneUptime via signerade webhook-ändpunkter:

| Leverantör | Återanropssökväg för SMS | Återanropssökväg för röst |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | Konfigureras via Event Destination |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| SIP Voice Gateway | Ej tillämpligt | `/notification/call/sip-status-callback/<id>/<token>` |

For **AWS End User Messaging / SNS** and **Azure Communication Services**, OneUptime generates the delivery report secret (`<token>`) automatically when you save the provider (or you can set a custom **Delivery Report Secret** under **Advanced**). Open the saved provider's settings to copy the finished callback URL, or pass `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) in `GLOBAL_SMS_PROVIDER_SECRETS_JSON`.

Administratörspanelen läser de här rapporterna för serverns egen leverantör. När fem SMS inom en timme, till tre eller fler nummer, inte levererades trots att leverantören tog emot dem, säger den att SMS misslyckas, tills ett SMS från samma nummer levereras. Samtal som inte kunde kopplas räknas på samma sätt. För Twilio räknas felkoden också: se [Testa leverans och återanrop separat](/docs/self-hosted/twilio-integration#4-testa-leverans-och-återanrop-separat).

## Nästa steg

:::cards
- [Air-gapped SMS och samtal](/docs/self-hosted/air-gapped-sms-and-calls): Driftsätt SMS, personsökare och lokala SIP-röstsamtal utan internet.
- [Twilio-integration](/docs/self-hosted/twilio-integration): Konfigurera Twilio-konton, röster och telefonnummer.
- [SMS- och samtalsgateway](/docs/self-hosted/sms-and-call-gateway): Anslut en anpassad JSON-webhookgateway.
- [Mätvärden för aviseringsleverans](/docs/self-hosted/notification-delivery-metrics): Övervaka leveranslatens och lyckandefrekvens per leverantör.
:::
