# SMS- und Anrufanbieter

OneUptime unterstützt 13 native SMS- und Sprachanrufanbieter für Public-Cloud-CPaaS-Plattformen, Hyperscaler und Air-Gapped-On-Premises-Infrastrukturen. Sie können sowohl global auf Serverebene als auch pro Projekt einen anderen Anbieter für SMS und für Sprachanrufe konfigurieren.

:::cards
- [Unterstützte Anbieter](#unterstützte-anbieter): Kanäle, interaktives DTMF, Richtlinien für eingehende Anrufe und Air-Gap-Fähigkeit vergleichen.
- [Kombiniertes Routing](#kombiniertes-routing): Beliebige SMS- und Sprachanbieter global oder pro Projekt kombinieren.
- [Im Dashboard konfigurieren](#im-dashboard-konfigurieren): Server-Standardwerte oder projektspezifische Anbieter-Zugangsdaten festlegen.
- [Umgebungs- und Helm-Überschreibungen](#umgebungs-und-helm-überschreibungen): Anbieter-Routing als Code mit Docker Compose oder Helm verwalten.
- [Air-Gapped SMS und Anrufe](/docs/self-hosted/air-gapped-sms-and-calls): Alarmierung ohne Internetzugang über SMPP, SNPP, Mobilfunkmodems oder SIP betreiben.
:::

## Kombiniertes Routing

Die SMS-Zustellung und die Sprachanruf-Zustellung werden bei jeder Warnung, jedem Bereitschaftsruf, jeder Telefonverifizierung und jeder Statusseiten-Benachrichtigung unabhängig voneinander aufgelöst. So kann eine Bereitstellung beispielsweise SMS über ein internes SMPP-SMSC oder Amazon SNS versenden und gleichzeitig interaktive Sprachanrufe über Telnyx, AWS End User Messaging oder das Offline-SIP Voice Gateway tätigen.

```mermaid title="Unabhängiges Routing für SMS- und Sprachanbieter"
flowchart TB
    Alert["OneUptime<br/>Benachrichtigung"]
    SmsPath["SMS-Kanal"]
    CallPath["Sprachanruf-Kanal"]
    SmsProv["SMS-Anbieter<br/>Twilio, AWS, SMPP, SNPP"]
    CallProv["Sprachanbieter<br/>Twilio, Telnyx<br/>SIP-Gateway"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

Auflösungsreihenfolge für jeden Kanal:

1. Projekt-Überschreibung unter **Projekteinstellungen > Benachrichtigungen > Benachrichtigungskanäle**, die zum jeweiligen Kanal passt (**Anrufe und SMS**, **Nur SMS** oder **Nur Anrufe**).
2. Globale Umgebungsüberschreibung (`GLOBAL_SMS_PROVIDER` oder `GLOBAL_CALL_PROVIDER`).
3. Globale Serverkonfiguration, gespeichert unter **Admin Dashboard > Einstellungen > Anrufe und SMS**.

## Unterstützte Anbieter

| Anbieter | SMS | Sprachanrufe | Interaktives DTMF | Eingehende Anrufe | Air-Gap-fähig |
| --- | --- | --- | --- | --- | --- |
| Twilio | Ja | Ja | Ja | Ja | Nein |
| AWS End User Messaging | Ja | Ja | Nein | Nein | GovCloud / VPC |
| Amazon SNS | Ja | Nein | Nein | Nein | GovCloud / VPC |
| Telnyx | Ja | Ja | Ja | Ja | Nein |
| Vonage | Ja | Ja | Ja | Ja | Nein |
| Plivo | Ja | Ja | Ja | Ja | Nein |
| Azure Communication Services | Ja | Ja | Ja | Nein | Azure Gov |
| Sinch | Ja | Ja | Ja | Nein | Regional EU/US/AU/BR/CA |
| HTTP-Vorlage (SMSEagle / Teltonika / Benutzerdefiniert) | Ja | Ja | Benutzerdefiniert | Nein | Ja |
| Natives SMPP v3.4 | Ja | Nein | Nein | Nein | Ja |
| Natives SNPP (RFC 1861) | Ja | Nein | Nein | Nein | Ja |
| SIP Voice Gateway | Nein | Ja | Ja | Ja | Ja |
| Benutzerdefiniertes SMS- und Anruf-Gateway | Ja | Ja | Über Aktions-URLs | Nein | Ja |

## Im Dashboard konfigurieren

:::steps
### Globale Einstellungen öffnen
Öffnen Sie im Admin Dashboard **Einstellungen > Anrufe und SMS**.

### SMS-Anbieter auswählen
Wählen Sie die Karte **SMS-Anbieter**, wählen Sie Ihren Anbieter aus, geben Sie die Verbindungsdetails und Zugangsdaten ein und klicken Sie auf **Speichern**. Geheime Felder werden im Ruhezustand verschlüsselt und niemals in API-Antworten zurückgegeben.

### Sprachanrufanbieter auswählen
Wählen Sie die Karte **Anrufanbieter** und entscheiden Sie sich entweder für denselben Anbieter oder für einen anderen Sprachanbieter, geben Sie die Zugangsdaten ein und klicken Sie auf **Speichern**.

### Zustellung testen
Verwenden Sie auf der Seite **Test-SMS senden** und **Testanruf starten**, um die Ende-zu-Ende-Zustellung zu überprüfen, bevor Sie produktive Bereitschaftspläne darüber leiten.
:::

### Projektbezogene Überschreibungen

Projekte können eigene Zugangsdaten für SMS- oder Sprachanbieter verwenden, ohne andere Projekte auf demselben Server zu beeinflussen. Öffnen Sie **Projekteinstellungen > Benachrichtigungen > Benachrichtigungskanäle**, fügen Sie eine Anbieterkonfiguration hinzu und legen Sie **Verwenden für** auf **Nur SMS**, **Nur Anrufe** oder **Anrufe und SMS** fest. Gespeicherte Zugangsdaten werden immer nur an die Adresse gesendet, für die sie eingegeben wurden: Wer die Adresse ändert, gibt sie erneut ein.

## Umgebungs- und Helm-Überschreibungen

Für GitOps-, Terraform- oder Kubernetes-Bereitstellungen, die Zugangsdaten in Secrets statt in PostgreSQL speichern, können Sie `GLOBAL_SMS_PROVIDER` und `GLOBAL_CALL_PROVIDER` unabhängig voneinander setzen. Solange eine davon gesetzt ist, zeigt das Admin Dashboard den Anbieter, den sie nennt, und was an dessen Einstellungen nicht stimmt. Geändert wird er nicht dort: Ändern Sie die Variable und starten Sie OneUptime neu.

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

Gültige Werte für `GLOBAL_SMS_PROVIDER`: `twilio`, `gateway`, `http-template`, `smpp`, `snpp`, `aws-end-user-messaging`, `aws-sns`, `telnyx`, `vonage`, `plivo`, `azure-acs` und `sinch`.

Gültige Werte für `GLOBAL_CALL_PROVIDER`: `twilio`, `gateway`, `http-template`, `aws-end-user-messaging`, `telnyx`, `vonage`, `plivo`, `azure-acs`, `sinch` und `sip-voice-gateway`.

> [!NOTE]
> Im Helm-Chart werden Inline-Werte für `smsProvider.secretsJson` und `callProvider.secretsJson` im Secret `<release>-integrations` gespeichert und über `secretKeyRef` statt als einfache Pod-Umgebungsvariablen eingebunden. Übergeben Sie für Produktionscluster ein extern verwaltetes Secret über `existingSecret.name`.

### Authentifizierung mit OAuth 2.0 und Token-Austausch für HTTP-Vorlagen

Für souveräne oder regulierte REST-Gateways für SMS und Sprachanrufe, die kurzlebige Tokens verlangen (etwa `client_credentials` nach OAuth 2.0 von **Keycloak** oder Login-Tokens von **Wazo `wazo-auth`**), konfigurieren Sie `tokenAuthMode` (`oauth2-client-credentials` oder `custom-login`), `tokenUrl`, `oauth2ClientId` / `oauth2ClientSecret`, `tokenResponseJsonPath` und `tokenHeaderName` unter **Erweitert** beim Anbieter **HTTP-Vorlage**. Vollständige JSON-Beispiele finden Sie unter [Air-Gapped SMS und Anrufe](/docs/self-hosted/air-gapped-sms-and-calls#authentifizierung-mit-oauth2-und-token-austausch-http-vorlage).

## Zustellungs-Callbacks

Cloud- und lokale Anbieter melden den asynchronen Zustellungsstatus sowie interaktive Tasteneingaben über signierte Webhook-Endpunkte an OneUptime zurück:

| Anbieter | SMS-Callback-Pfad | Sprach-Callback-Pfad |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | Über Event Destination konfiguriert |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| SIP Voice Gateway | Nicht zutreffend | `/notification/call/sip-status-callback/<id>/<token>` |

Für **AWS End User Messaging / SNS** und **Azure Communication Services** erzeugt OneUptime das Geheimnis für Zustellberichte (`<token>`) automatisch, wenn Sie den Anbieter speichern (oder Sie legen unter **Erweitert** ein eigenes **Zustellbericht-Geheimnis** fest). Öffnen Sie die Einstellungen des gespeicherten Anbieters, um die fertige Callback-URL zu kopieren, oder übergeben Sie `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) in `GLOBAL_SMS_PROVIDER_SECRETS_JSON`.

Das Admin Dashboard liest diese Meldungen für den eigenen Anbieter des Servers. Wurden innerhalb einer Stunde fünf SMS an drei oder mehr Nummern nicht zugestellt, obwohl der Anbieter sie angenommen hat, meldet es, dass SMS fehlschlagen, bis eine SMS von derselben Nummer zugestellt wird. Anrufe, die nicht verbunden werden konnten, zählen genauso. Bei Twilio zählt auch der Fehlercode: siehe [Zustellung und Callbacks getrennt testen](/docs/self-hosted/twilio-integration#4-zustellung-und-callbacks-getrennt-testen).

## Nächste Schritte

:::cards
- [Air-Gapped SMS und Anrufe](/docs/self-hosted/air-gapped-sms-and-calls): SMS, Pager und lokale SIP-Sprachanrufe ohne Internetzugang bereitstellen.
- [Twilio-Integration](/docs/self-hosted/twilio-integration): Twilio-Konten, Stimmen und Telefonnummern konfigurieren.
- [SMS- und Anruf-Gateway](/docs/self-hosted/sms-and-call-gateway): Ein benutzerdefiniertes JSON-Webhook-Gateway anbinden.
- [Metriken zur Benachrichtigungszustellung](/docs/self-hosted/notification-delivery-metrics): Zustellungslatenz und Erfolgsquoten pro Anbieter überwachen.
:::
