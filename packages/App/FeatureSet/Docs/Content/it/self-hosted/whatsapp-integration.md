# Integrazione WhatsApp

Collega il tuo account [Meta WhatsApp Business Platform](https://business.facebook.com/) al tuo server OneUptime self-hosted affinché i reperibili ricevano avvisi, incidenti e codici di verifica su WhatsApp. L'invio richiede solo due credenziali — un **Access Token** permanente e il **Phone Number ID** numerico — e funziona tramite HTTPS in uscita senza porte in ingresso.

:::cards
- [Collegare Meta WhatsApp](#collegare-meta-whatsapp): Crea un token System User e verifica le credenziali in un solo passaggio.
- [Approvare i modelli di messaggio](#approvare-i-modelli-di-messaggio): Inizia dai due modelli essenziali e verifica lo stato di approvazione in tempo reale.
- [Inviare un messaggio di prova](#inviare-un-messaggio-di-prova): Conferma la consegna con `oneuptime_test_notification`.
- [Abilitare WhatsApp per i progetti](#abilitare-whatsapp-per-i-progetti): Attiva WhatsApp per progetto così i membri del team possono verificare i loro numeri.
- [Webhook di stato di consegna (facoltativo)](#webhook-di-stato-di-consegna-facoltativo): Monitora le ricevute Delivered, Read e Failed da Meta.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): Errori comuni di Meta WhatsApp e come risolverli.
:::

## Come funziona

```mermaid title="Invio di avvisi e aggiornamenti opzionali di consegna tramite Meta WhatsApp"
flowchart TB
    oneuptime["OneUptime"] -->|"HTTPS in uscita<br/>(messaggio modello)"| meta["Meta Graph API"]
    meta --> responder["WhatsApp del reperibile"]
    meta -.->|"Webhook firmato facoltativo<br/>(Delivered / Read / Failed)"| oneuptime
```

Ogni avviso e codice di verifica in uscita viene inviato via HTTPS da OneUptime a `graph.facebook.com`. Meta richiede un modello approvato per ogni messaggio WhatsApp avviato dall'azienda. I webhook di stato di consegna sono facoltativi: senza di essi gli avvisi partono normalmente; aggiungendoli OneUptime registra `Delivered`, `Read` e `Failed` nei log WhatsApp e nelle timeline di reperibilità.

## Collegare Meta WhatsApp

:::steps
### Creare un token System User in Meta Business Manager

Accedi a [Meta Business Manager](https://business.facebook.com/), apri **Business Settings → Accounts → WhatsApp Accounts** e seleziona l'account proprietario del tuo numero mittente approvato. In **Business Settings → Users → System Users**, crea un utente di sistema **Admin**, assegnalo all'account WhatsApp Business e genera un token permanente con i permessi `whatsapp_business_messaging` e `whatsapp_business_management`.

### Copiare Access Token e Phone Number ID

Copia l'**Access Token** permanente e il **Phone Number ID** numerico del tuo numero mittente da Meta WhatsApp Manager. Assicurati di copiare il **Phone Number ID** numerico, non il numero di telefono formattato.

### Collegare nella Dashboard Amministratore

Nella Dashboard Amministratore, apri **Impostazioni → WhatsApp**, incolla **Access Token** e **Phone Number ID**, quindi fai clic su **Connect WhatsApp**.

OneUptime verifica entrambe le credenziali in tempo reale con Meta Graph API prima di salvarle. Se il server non riesce a raggiungere `graph.facebook.com` durante il salvataggio, fai clic su **Save credentials without verifying** sotto **Connect WhatsApp**.
:::

## Approvare i modelli di messaggio

Meta blocca ogni messaggio modello WhatsApp finché un modello con nome esatto, lingua (`en`) e segnaposto delle variabili non viene approvato in [Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/).

Inizia con questi due modelli essenziali:

| Nome modello | Categoria | Usato per |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **Send Test Message** in **Dashboard Amministratore → Impostazioni → WhatsApp** |
| `oneuptime_verification_code` | Authentication | Codici di verifica a 6 cifre quando i reperibili aggiungono un numero WhatsApp |

In **Dashboard Amministratore → Impostazioni → WhatsApp**, entrambi i modelli essenziali compaiono nella scheda **Message Templates** con pulsanti di copia immediata per nome e testo. Fai clic su **Browse All Templates** per cercare e copiare tutti i modelli di reperibilità e proprietari.

### Verificare lo stato di approvazione in tempo reale

Espandi **More settings**, fai clic su **Edit Meta IDs** e salva il tuo **Business Account ID** numerico (WABA ID) da **Business Settings → Business Info** (o **Business Settings → WhatsApp Accounts → Settings**). Poi fai clic su **Check Approval Status** in **Message Templates** per leggere i conteggi Approved, Pending, Missing e Rejected direttamente da Meta Graph API.

## Inviare un messaggio di prova

:::steps
### Verificare che il modello di prova sia approvato

Assicurati che `oneuptime_test_notification` sia approvato in Meta WhatsApp Manager.

### Inviare la prova

In **Send Test Message**, inserisci un numero destinatario in formato internazionale E.164 completo (ad esempio `+11234567890`) e fai clic su **Send Test Message**. Verifica che il messaggio arrivi su WhatsApp.
:::

## Abilitare WhatsApp per i progetti

:::steps
### Attivare WhatsApp in ogni progetto

WhatsApp è disattivato per impostazione predefinita in ogni nuovo progetto. Un Proprietario del progetto, un **Billing Admin** o chi ha **Manage Billing** attiva **WhatsApp** in **Impostazioni progetto → Notifiche → Canali di notifica**. Un Amministratore del progetto non può cambiare questa impostazione.

### I reperibili aggiungono e verificano i propri numeri

I membri del team aprono **Impostazioni utente → Metodi di notifica → WhatsApp**, fanno clic su **Add WhatsApp Number** e inseriscono il codice a 6 cifre inviato tramite `oneuptime_verification_code`.

### Scegliere eventi e regole di reperibilità

La verifica aggiunge subito le regole di reperibilità predefinite. I reperibili scelgono quali aggiornamenti arrivano su WhatsApp in **Impostazioni utente → Impostazioni di notifica** e personalizzano la catena in **Impostazioni utente → Come contattarmi**.
:::

## Webhook di stato di consegna (facoltativo)

Avvisi e codici di verifica funzionano senza webhook. Se il tuo server è raggiungibile via HTTPS pubblico e vuoi che Meta invii gli aggiornamenti `Delivered`, `Read` e `Failed` a OneUptime:

:::steps
### Generare un Verify Token e salvare l'App Secret

In **Dashboard Amministratore → Impostazioni → WhatsApp**, espandi **More settings** in fondo alla pagina. Fai clic su **Generate Verify Token** affinché OneUptime generi e salvi un **Webhook Verify Token** sicuro. Poi apri [Meta for Developers](https://developers.facebook.com/apps/), copia il tuo **App Secret** da **Settings → Basic** e salvalo tramite **Edit Webhook Settings**.

### Iscriversi in Meta for Developers

Nella tua app Meta, apri **WhatsApp → Configuration → Webhooks** e fai clic su **Configure**. Incolla **Webhook Callback URL** (`https://<your-host>/api/notification/whatsapp/webhook`) e il tuo **Webhook Verify Token**, invia per verificare e iscriviti al campo `messages`.
:::

OneUptime controlla l'intestazione `X-Hub-Signature-256` su ogni richiesta in ingresso `POST /api/notification/whatsapp/webhook` con il tuo **App Secret** e rifiuta le richieste non firmate o non valide. Consulta [Dietro una VPN o un firewall](/docs/self-hosted/behind-a-firewall#whatsapp) per i dettagli sul firewall.

## Risoluzione dei problemi

:::details "Meta rejected this access token" o errori di token scaduto
I token temporanei della pagina API Setup di Meta scadono dopo 24 ore. Genera un token permanente per un System User **Admin** in Meta Business Manager con i permessi `whatsapp_business_messaging` e `whatsapp_business_management`, poi fai clic su **Edit Credentials** per aggiornarlo.
:::

:::details "Template name does not exist in the translation" durante il test
Crea `oneuptime_test_notification` (lingua `en`) in Meta WhatsApp Manager e attendi l'approvazione di Meta. Salva il tuo **Business Account ID** e fai clic su **Check Approval Status** per confermare che Meta lo segnali come **Approved**.
:::

:::details I membri del team non possono aggiungere un numero WhatsApp in un progetto
WhatsApp è disattivato in ogni nuovo progetto. Chiedi a un Proprietario del progetto, a un **Billing Admin** o a qualcuno con **Manage Billing** di attivare **WhatsApp** in **Impostazioni progetto → Notifiche → Canali di notifica**.
:::

:::details Lo stato di consegna resta su "Sent" invece di "Delivered" o "Read"
Espandi **More settings** in **Dashboard Amministratore → Impostazioni → WhatsApp** e verifica che sia **Webhook Verify Token** sia **App Secret** siano impostati, che il server sia raggiungibile via HTTPS pubblico su `/api/notification/whatsapp/webhook` e che l'app Meta sia iscritta al campo webhook `messages`.
:::

## Passaggi successivi

:::cards
- [Metodi di notifica](/docs/notifications/notification-methods): Come i reperibili aggiungono e verificano i numeri WhatsApp.
- [Dietro una VPN o un firewall](/docs/self-hosted/behind-a-firewall#whatsapp): Mantieni OneUptime fuori da internet pubblico inviando comunque avvisi WhatsApp.
- [Metriche di consegna delle notifiche](/docs/self-hosted/notification-delivery-metrics): Misura tassi di consegna ed errori WhatsApp.
- [Integrazione Telegram](/docs/self-hosted/telegram-integration): Collega un bot Telegram accanto a WhatsApp.
:::
