# Integrazione Telegram

Collega un bot [Telegram](https://telegram.org) al tuo server OneUptime self-hosted affinché i reperibili ricevano avvisi, incidenti e aggiornamenti direttamente su Telegram. La configurazione richiede circa un minuto con [@BotFather](https://t.me/BotFather) e funziona subito dietro una VPN o un firewall, senza alcuna porta in ingresso e senza comandi `curl`.

:::cards
- [Collega il tuo bot](#collega-il-tuo-bot): Crea un bot con `@BotFather` e collegalo in un solo passaggio.
- [Invia un messaggio di prova](#invia-un-messaggio-di-prova): Conferma che il bot possa recapitare messaggi a una chat Telegram.
- [Abilita Telegram per i progetti](#abilita-telegram-per-i-progetti): Attiva Telegram per progetto e collega gli account dei reperibili.
- [Polling vs. webhook](#polling-vs-webhook): Come OneUptime riceve i messaggi di verifica `/start`.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): Errori comuni di Telegram e come risolverli.
:::

## Come funziona

```mermaid title="Collegamento e avvisi tramite il tuo bot Telegram"
flowchart TB
    responder["Reperibile invia<br/>codice /start"] --> telegram["API Bot di Telegram"]
    telegram -->|"Polling o webhook"| oneuptime["OneUptime"]
    oneuptime -->|"HTTPS in uscita"| alert["Avviso nella chat<br/>del reperibile"]
```

L'invio degli avvisi utilizza sempre HTTPS in uscita da OneUptime verso `api.telegram.org`. Per collegare un account Telegram personale, ogni reperibile invia `/start <code>` al tuo bot in modo che OneUptime possa acquisirne l'ID chat. Per impostazione predefinita, OneUptime esegue il polling di Telegram tramite HTTPS in uscita (**Poll Telegram for Messages**), quindi nulla deve raggiungere il tuo server da Internet.

## Collega il tuo bot

:::steps
### Crea un bot su Telegram

Apri Telegram, avvia una chat con [@BotFather](https://t.me/BotFather) e invia `/newbot`. Segui le istruzioni per scegliere un nome visualizzato e un nome utente che termini con `bot` (ad esempio `OneUptimeAlertsBot`). Copia il token restituito da BotFather, come `8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321`.

### Incolla il token in OneUptime

Nella dashboard di amministrazione, vai su **Impostazioni → Telegram**, incolla il token in **Bot Token** e fai clic su **Connect Bot**.

OneUptime verifica il token con Telegram, compila automaticamente il nome utente del bot e attiva **Poll Telegram for Messages**.
:::

Se il tuo server non può raggiungere `api.telegram.org` durante il salvataggio delle impostazioni, fai clic su **Enter bot username manually** sotto il campo del token per salvare direttamente **Bot Token** e **Bot Username**.

## Invia un messaggio di prova

:::steps
### Avvia una chat con il tuo bot

Apri il tuo bot su Telegram (fai clic sul link `@username` in cima alla scheda **Telegram Bot**) e invia `/start`. Telegram consente a un bot di inviare messaggi a una persona solo dopo che questa ha avviato una chat con il bot.

### Trova il tuo ID chat

Invia un messaggio qualsiasi a [@userinfobot](https://t.me/userinfobot) su Telegram per vedere il tuo ID chat numerico.

### Invia la prova

Inserisci quell'ID chat sotto **Send Test Message** e fai clic su **Send Test Message**. Conferma che la notifica di prova arrivi su Telegram.
:::

## Abilita Telegram per i progetti

:::steps
### Attiva Telegram in ogni progetto

Telegram parte disattivato in ogni nuovo progetto. Un Proprietario del progetto, un **Amministratore della fatturazione** o qualcuno con **Manage Billing** attiva **Telegram** in **Impostazioni del progetto → Notifiche → Canali di notifica**. Un Amministratore del progetto non può modificare questo interruttore.

### I reperibili collegano i propri account

I membri del team aprono **Impostazioni utente → Metodi di notifica → Telegram** e fanno clic su **Add Telegram Account**. La finestra **Verify Telegram Account** si apre subito così possono scansionare il codice QR, fare clic su **Open in Telegram** o copiare il comando `/start` in Telegram, poi fare clic su **I've sent the message — check**.

### Scegli eventi e regole di reperibilità

La verifica dell'account aggiunge subito le regole di reperibilità predefinite. I reperibili possono scegliere quali aggiornamenti ricevere su Telegram in **Impostazioni utente → Impostazioni di notifica** e regolare la propria scala di chiamata in **Impostazioni utente → Come contattarmi**.
:::

## Polling vs. webhook

Gli utenti collegano il proprio account Telegram inviando `/start <code>` al tuo bot. OneUptime può ricevere questi messaggi in due modi:

| Modalità | Ideale per | Accesso in ingresso richiesto |
| --- | --- | --- |
| **Poll Telegram for Messages** (predefinito) | Quasi tutte le installazioni, incluse quelle dietro VPN o firewall | Nessuno (solo HTTPS in uscita) |
| **Webhook** (opzionale) | Installazioni HTTPS pubbliche che preferiscono il push da Telegram | `POST /api/notification/telegram/webhook` su HTTPS |

### Polling (consigliato)

**Connect Bot** attiva automaticamente **Poll Telegram for Messages**. OneUptime recupera i nuovi messaggi `/start` da Telegram ogni pochi secondi via HTTPS in uscita, senza segreto webhook e senza regole firewall in ingresso. Se sul bot era registrato un webhook, OneUptime lo rimuove automaticamente perché Telegram recapita gli aggiornamenti a un webhook oppure tramite `getUpdates`, mai entrambi.

### Webhook (opzionale)

Se il tuo server è raggiungibile su HTTPS pubblico e preferisci che Telegram invii i messaggi `/start` direttamente a OneUptime:

:::steps
### Apri More settings

In **Admin Dashboard → Impostazioni → Telegram**, espandi **More settings** in fondo alla pagina.

### Disattiva il polling

Disattiva **Poll Telegram for Messages**.

### Registra il webhook con un clic

Fai clic su **Register Webhook**. OneUptime genera un token segreto sicuro di 43 caratteri, lo salva e richiama automaticamente l'API `setWebhook` di Telegram per `POST /api/notification/telegram/webhook`.
:::

Dalla stessa sezione puoi fare clic su **Check Status** per visualizzare l'URL registrato su Telegram, gli aggiornamenti in sospeso e l'ultimo errore di recapito, fare clic su **Rotate Secret** per generare un nuovo segreto `X-Telegram-Bot-Api-Secret-Token` e aggiornare Telegram, oppure espandere **Show manual curl command** se registri il webhook verso un URL proxy inverso personalizzato.

Telegram invia richieste webhook da `149.154.160.0/20` e `91.108.4.0/22`, quindi i firewall possono limitare l'accesso in ingresso a tali intervalli. Vedi [Dietro una VPN o un firewall](/docs/self-hosted/behind-a-firewall#telegram).

## Risoluzione dei problemi

:::details "Forbidden: bot can't initiate conversation with a user"
Telegram impedisce ai bot di scrivere a un utente finché questi non avvia una chat con il bot. Apri il bot su Telegram, invia `/start` e riprova **Send Test Message**.
:::

:::details "Telegram did not accept this bot token" o "Unauthorized"
Verifica di aver copiato il token completo da `@BotFather` (`digits:characters`), senza spazi o testo aggiuntivo. Se il token è stato revocato su `@BotFather`, fai clic su **Edit Bot** e salva il token attuale.
:::

:::details I membri del team non possono aggiungere un account Telegram in un progetto
Telegram parte disattivato in ogni progetto. Chiedi a un Proprietario del progetto, a un **Amministratore della fatturazione** o a qualcuno con **Manage Billing** di attivare **Telegram** in **Impostazioni del progetto → Notifiche → Canali di notifica**.
:::

:::details La verifica dell'account resta su "Still waiting"
Espandi **More settings** in **Admin Dashboard → Impostazioni → Telegram**. Se **Poll Telegram for Messages** è attivo, verifica che il server raggiunga `api.telegram.org` su HTTPS. Se usi un webhook, fai clic su **Check Status** per verificare che Telegram raggiunga il tuo endpoint HTTPS senza errori di certificato o firewall.
:::

:::details "Telegram webhooks require an HTTPS URL"
Telegram recapita i webhook solo a endpoint HTTPS pubblici con un certificato TLS attendibile. Mantieni attivo **Poll Telegram for Messages** se il server OneUptime gira su HTTP semplice o in una rete privata.
:::

## Prossimi passi

:::cards
- [Metodi di notifica](/docs/notifications/notification-methods): Come i reperibili collegano e verificano il proprio account Telegram.
- [Dietro una VPN o un firewall](/docs/self-hosted/behind-a-firewall#telegram): Mantieni OneUptime fuori da Internet pubblico usando comunque gli avvisi Telegram.
- [Passo di flusso di lavoro Telegram](/docs/integrations/telegram): Pubblica aggiornamenti di avvisi e incidenti in un gruppo o canale Telegram da un flusso di lavoro.
- [Metriche di recapito delle notifiche](/docs/self-hosted/notification-delivery-metrics): Misura tassi di recapito ed errori di Telegram.
:::
