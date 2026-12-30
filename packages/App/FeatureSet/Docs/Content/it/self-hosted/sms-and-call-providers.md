# Provider SMS e chiamate

OneUptime supporta 13 provider nativi di SMS e chiamate vocali su piattaforme CPaaS in cloud pubblico, hyperscaler e infrastrutture on-premises in rete isolata. Puoi configurare un provider diverso per gli SMS e per le chiamate vocali sia a livello globale del server sia per singolo progetto.

:::cards
- [Provider supportati](#provider-supportati): Confrontare canali, DTMF interattivo, criteri per le chiamate in entrata e supporto per reti isolate.
- [Instradamento combinato](#instradamento-combinato): Abbinare qualsiasi provider SMS a qualsiasi provider vocale a livello globale o per progetto.
- [Configurazione nella dashboard](#configurazione-nella-dashboard): Impostare i valori predefiniti del server o le credenziali dei provider per progetto.
- [Sostituzioni tramite variabili d'ambiente e Helm](#sostituzioni-tramite-variabili-dambiente-e-helm): Gestire l'instradamento dei provider come codice con Docker Compose o Helm.
- [SMS e chiamate in rete isolata](/docs/self-hosted/air-gapped-sms-and-calls): Eseguire gli avvisi senza accesso a Internet tramite SMPP, SNPP, modem cellulari o SIP.
:::

## Instradamento combinato

La consegna degli SMS e quella delle chiamate vocali vengono risolte in modo indipendente per ogni avviso, chiamata di reperibilità, verifica telefonica e notifica della pagina di stato. Ad esempio, una distribuzione può inviare SMS tramite un SMSC SMPP interno o Amazon SNS effettuando al contempo chiamate vocali interattive tramite Telnyx, AWS End User Messaging o il SIP Voice Gateway offline.

```mermaid title="Instradamento indipendente dei provider SMS e voce"
flowchart TB
    Alert["Notifica OneUptime"]
    SmsPath["Canale SMS"]
    CallPath["Canale chiamate vocali"]
    SmsProv["Provider SMS<br/>Twilio, AWS, SMPP, SNPP"]
    CallProv["Provider vocale<br/>Twilio, Telnyx<br/>Gateway SIP"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

Ordine di risoluzione per ciascun canale:

1. Sostituzione a livello di progetto configurata in **Impostazioni del progetto > Notifiche > Canali di notifica** corrispondente al canale (**Chiamate e SMS**, **Solo SMS** o **Solo chiamate**).
2. Sostituzione globale tramite variabile d'ambiente (`GLOBAL_SMS_PROVIDER` o `GLOBAL_CALL_PROVIDER`).
3. Configurazione globale del server salvata in **Admin Dashboard > Impostazioni > Chiamate e SMS**.

## Provider supportati

| Provider | SMS | Chiamate vocali | DTMF interattivo | Chiamate in entrata | Pronto per rete isolata |
| --- | --- | --- | --- | --- | --- |
| Twilio | Sì | Sì | Sì | Sì | No |
| AWS End User Messaging | Sì | Sì | No | No | GovCloud / VPC |
| Amazon SNS | Sì | No | No | No | GovCloud / VPC |
| Telnyx | Sì | Sì | Sì | Sì | No |
| Vonage | Sì | Sì | Sì | Sì | No |
| Plivo | Sì | Sì | Sì | Sì | No |
| Azure Communication Services | Sì | Sì | Sì | No | Azure Gov |
| Sinch | Sì | Sì | Sì | No | Regionale EU/US/AU/BR/CA |
| Modello HTTP (SMSEagle / Teltonika / Personalizzato) | Sì | Sì | Personalizzato | No | Sì |
| SMPP v3.4 nativo | Sì | No | No | No | Sì |
| SNPP nativo (RFC 1861) | Sì | No | No | No | Sì |
| SIP Voice Gateway | No | Sì | Sì | Sì | Sì |
| Gateway personalizzato per SMS e chiamate | Sì | Sì | Tramite URL di azione | No | Sì |

## Configurazione nella dashboard

:::steps
### Apri le impostazioni globali
Nell'Admin Dashboard, apri **Impostazioni > Chiamate e SMS**.

### Scegli il provider SMS
Seleziona la scheda **Provider SMS**, scegli il tuo provider, inserisci i dettagli di connessione e le credenziali, quindi fai clic su **Salva**. I campi segreti vengono crittografati a riposo e non vengono mai restituiti nelle risposte API.

### Scegli il provider delle chiamate vocali
Seleziona la scheda **Provider delle chiamate**, scegli lo stesso provider o un provider vocale diverso, inserisci le relative credenziali e fai clic su **Salva**.

### Testa la consegna
Usa **Invia SMS di prova** e **Fai una chiamata di prova** nella pagina per verificare la consegna end-to-end prima di instradare le pianificazioni di reperibilità di produzione.
:::

### Sostituzioni per progetto

I progetti possono utilizzare le proprie credenziali per i provider SMS o vocali senza influire sugli altri progetti sullo stesso server. Apri **Impostazioni del progetto > Notifiche > Canali di notifica**, aggiungi una configurazione del provider e imposta **Usa per** su **Solo SMS**, **Solo chiamate** o **Chiamate e SMS**. Una credenziale salvata viene inviata solo all'indirizzo per cui è stata inserita: cambiare l'indirizzo la richiede di nuovo.

## Sostituzioni tramite variabili d'ambiente e Helm

Per distribuzioni GitOps, Terraform o Kubernetes che archiviano le credenziali nei Secret anziché in PostgreSQL, imposta `GLOBAL_SMS_PROVIDER` e `GLOBAL_CALL_PROVIDER` in modo indipendente. Finché una delle due è impostata, l'Admin Dashboard mostra il provider che indica e ciò che non va nelle sue impostazioni. Non si modifica lì: modifica la variabile e riavvia OneUptime.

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

Valori validi per `GLOBAL_SMS_PROVIDER`: `twilio`, `gateway`, `http-template`, `smpp`, `snpp`, `aws-end-user-messaging`, `aws-sns`, `telnyx`, `vonage`, `plivo`, `azure-acs` e `sinch`.

Valori validi per `GLOBAL_CALL_PROVIDER`: `twilio`, `gateway`, `http-template`, `aws-end-user-messaging`, `telnyx`, `vonage`, `plivo`, `azure-acs`, `sinch` e `sip-voice-gateway`.

> [!NOTE]
> Nel chart Helm, i valori inline `smsProvider.secretsJson` e `callProvider.secretsJson` vengono archiviati nel Secret `<release>-integrations` e iniettati tramite `secretKeyRef` anziché come semplici variabili d'ambiente del pod. Per i cluster di produzione, passa un Secret gestito esternamente con `existingSecret.name`.

### Autenticazione con OAuth 2.0 e scambio di token per i modelli HTTP

Per i gateway REST per SMS e voce sovrani o regolamentati che richiedono token di breve durata (come `client_credentials` di OAuth 2.0 in **Keycloak** o i token di login di **Wazo `wazo-auth`**), configura `tokenAuthMode` (`oauth2-client-credentials` o `custom-login`), `tokenUrl`, `oauth2ClientId` / `oauth2ClientSecret`, `tokenResponseJsonPath` e `tokenHeaderName` in **Avanzato**, nel provider **Modello HTTP**. Vedi [SMS e chiamate in rete isolata](/docs/self-hosted/air-gapped-sms-and-calls#autenticazione-con-oauth2-e-scambio-di-token-modello-http) per esempi JSON completi.

## Callback di consegna

I provider cloud e locali inviano in modo asincrono lo stato di consegna e i tasti premuti sul tastierino a OneUptime tramite endpoint webhook firmati:

| Provider | Percorso callback SMS | Percorso callback vocale |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | Configurato tramite Event Destination |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| SIP Voice Gateway | Non applicabile | `/notification/call/sip-status-callback/<id>/<token>` |

Per **AWS End User Messaging / SNS** e **Azure Communication Services**, OneUptime genera automaticamente il segreto per i rapporti di consegna (`<token>`) quando salvi il provider (oppure puoi impostare un tuo **Segreto per i rapporti di consegna** in **Avanzato**). Apri le impostazioni del provider salvato per copiare l'URL di callback completo, oppure passa `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) in `GLOBAL_SMS_PROVIDER_SECRETS_JSON`.

L'Admin Dashboard legge questi rapporti per il provider proprio del server. Quando entro un'ora cinque SMS verso tre o più numeri non sono stati consegnati, benché il provider li avesse accettati, dice che gli SMS sono in errore, finché non ne viene consegnato uno dallo stesso numero. Le chiamate che non è stato possibile collegare contano allo stesso modo. Per Twilio conta anche il codice di errore: vedi [Verificare separatamente consegna e callback](/docs/self-hosted/twilio-integration#4-verificare-separatamente-consegna-e-callback).

## Passaggi successivi

:::cards
- [SMS e chiamate in rete isolata](/docs/self-hosted/air-gapped-sms-and-calls): Distribuire SMS, cercapersone e chiamate vocali SIP locali senza accesso a Internet.
- [Integrazione Twilio](/docs/self-hosted/twilio-integration): Configurare account Twilio, voci e numeri di telefono.
- [Gateway per SMS e chiamate](/docs/self-hosted/sms-and-call-gateway): Collegare un gateway webhook JSON personalizzato.
- [Metriche di consegna delle notifiche](/docs/self-hosted/notification-delivery-metrics): Monitorare la latenza di consegna e i tassi di successo per provider.
:::
