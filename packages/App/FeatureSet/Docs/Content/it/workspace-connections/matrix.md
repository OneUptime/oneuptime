# Matrix

Connetti OneUptime a qualsiasi homeserver Matrix (Synapse, Dendrite, Conduit) e a ecosistemi Matrix sovrani come Element, Tchap e BwMessenger. Pubblica incidenti, avvisi, episodi, manutenzioni programmate, monitor, SLO e aggiornamenti di reperibilità nelle stanze Matrix, crea automaticamente stanze private per ogni incidente, invita i referenti e agisci sugli incidenti direttamente da Matrix con comandi bot o reazioni.

:::cards
- [Connetti Matrix](#connetti-matrix): Crea un account bot sul tuo homeserver e connetti il progetto.
- [Connetti il tuo account](#connetti-il-tuo-account-matrix): Collega il tuo ID utente Matrix per eseguire comandi bot a tuo nome.
- [Regole di notifica](#regole-di-notifica): Pubblica in stanze esistenti o crea una stanza dedicata per ogni incidente.
- [Comandi bot e Appservice](#comandi-bot-e-appservice): Configura Synapse o Dendrite per `!ack`, `!resolve`, `!note` e reazioni emoji.
- [Rete, CA interna ed E2EE](#rete-ca-interna-ed-e2ee): Rete self-hosted, attendibilità di una CA personalizzata e indicazioni sulla crittografia delle stanze.
:::

## Come funziona

```mermaid title="Da un evento in OneUptime a una stanza Matrix"
flowchart TB
    event["Incidente, avviso o evento<br/>creato o aggiornato"] --> rules{"Regole di notifica<br/>le cui condizioni corrispondono"}
    rules -->|"Crea una stanza<br/>per ciascuno"| own["Stanza privata dell'incidente<br/>con referenti invitati"]
    rules -->|"Pubblica in stanze esistenti"| existing["Le tue stanze Matrix esistenti"]
    own --> message["Messaggio formattato via<br/>/_matrix/client/v3"]
    existing --> message
    message -->|"Il referente invia !ack,<br/>!resolve, !note o reagisce"| change["Appservice invia l'evento<br/>a OneUptime come quell'utente"]
```

Due connessioni rendono possibile il flusso:

- **La connessione del progetto**, configurata una volta: un utente bot Matrix dedicato (es. `@oneuptime-bot:matrix.internal.gov`) con il token di accesso memorizzato cifrato a riposo sul server OneUptime. Pubblica messaggi, crea stanze per gli incidenti e invita i referenti tramite l'API Client-Server standard di Matrix (`/_matrix/client/v3`).
- **La connessione personale**: ogni referente collega il proprio ID utente Matrix (`@alice:matrix.internal.gov`) tramite un link di verifica monouso ricevuto via messaggio diretto. Comandi e reazioni in ingresso vengono eseguiti con i permessi di progetto propri di quel referente in OneUptime.

## Prima di iniziare

- **Un ruolo che può connettere il progetto:** **Proprietario del progetto**, **Amministratore del progetto** o **Membro del progetto**. Per disconnettere occorre **Proprietario del progetto** o **Amministratore del progetto**.
- **Un homeserver Matrix** (Synapse, Dendrite, Conduit o un server gestito Element, Tchap o BwMessenger) su cui puoi creare un account bot dedicato e ottenerne il token di accesso.
- **Stanze incidenti non cifrate** (consigliato per le stanze incidenti gestite dal bot) oppure un proxy di crittografia locale come Pantalaimon se le policy del tuo homeserver impongono E2EE su tutte le stanze.

OneUptime comunica direttamente con il tuo homeserver Matrix senza relay cloud esterni né dipendenze di terze parti.

## Connetti Matrix

:::steps
### Crea un account bot dedicato sull'homeserver

Registra un utente bot dedicato sul tuo homeserver Matrix (es. `@oneuptime-bot:matrix.internal.gov`) e genera per esso un token di accesso a lunga durata. Non riutilizzare l'account personale di un utente umano.

### Invita il bot nelle stanze esistenti

Invita l'utente bot in ogni stanza Matrix esistente in cui OneUptime deve pubblicare. Per le stanze che OneUptime crea automaticamente per ogni incidente o avviso, il bot è già il creatore della stanza e vi resta.

### Verifica e connetti in OneUptime

Apri **Impostazioni del progetto** > **Area di lavoro** > **Matrix**. Fai clic su **Testa la connessione** per verificare l'URL del tuo homeserver (es. `https://matrix.internal.gov`) e il token di accesso del bot tramite `/_matrix/client/v3/account/whoami` senza salvare. Poi fai clic su **Connetti Matrix**, inserisci l'URL dell'homeserver e il token di accesso del bot e, se vuoi, espandi **Altri campi** per impostare:

- **Visibilità predefinita stanza**: **Privata (solo su invito)** (predefinita) o **Pubblico** per le stanze incidenti create automaticamente.
- **URL client web**: l'URL web del tuo Element, Tchap o BwMessenger (es. `https://element.internal.gov`) affinché i pulsanti **Apri in Matrix** aprano le stanze nel tuo client invece che su `matrix.to`.
- **Token HS Appservice**: il `hs_token` della tua registrazione Appservice Matrix se vuoi comandi bot e reazioni emoji in ingresso.

Finché nessun workspace è collegato, la sezione **Area di lavoro** dei menu Incidenti, Avvisi, Manutenzione programmata, Monitor e Reperibilità contiene **Collega un'area di lavoro**, che porta anch'esso qui.

### Aggiungi una regola di notifica

Vai su **Incidenti** > **Area di lavoro** > **Matrix** (o Avvisi, Monitor, Reperibilità, Manutenzione programmata, Eventi di sicurezza o SLOs) e crea una regola. La sezione **Area di lavoro** elenca solo gli spazi di chat che il tuo progetto ha collegato, quindi **Matrix** vi compare non appena è collegato. Vedi [Regole di notifica](#regole-di-notifica).
:::

Il token di accesso del bot e il `hs_token` Appservice sono memorizzati cifrati solo sul server OneUptime e non vengono mai restituiti al browser.

## Connetti il tuo account Matrix

Per eseguire comandi bot (`!ack`, `!resolve`, `!note`) a tuo nome e consentire a OneUptime di invitarti nelle stanze degli incidenti create automaticamente, collega il tuo ID utente Matrix:

:::steps
### Richiedi un link di verifica

Apri **Impostazioni utente** > **Area di lavoro** > **Matrix**, fai clic su **Connetti il tuo account Matrix** e inserisci il tuo ID utente Matrix completo (es. `@alice:matrix.internal.gov`).

### Apri il link dai tuoi messaggi diretti Matrix

OneUptime ti invita in una stanza di messaggi diretti e vi invia un link di verifica, ogni link in una nuova stanza. Aprilo nello stesso browser entro 15 minuti.
:::

Ogni link di verifica è monouso, vincolato alla sessione browser che lo ha richiesto e scade dopo 15 minuti. Nessuno può collegare l'account Matrix di un'altra persona senza controllare sia la sessione OneUptime sia l'account Matrix.

## Regole di notifica

Le regole di notifica Matrix supportano tutti e sette i prodotti sotto **Area di lavoro** > **Matrix**: **Incidenti** (inclusi Episodi di incidenti e Riepiloghi), **Avvisi** (inclusi Episodi di avvisi e Riepiloghi), **Manutenzione programmata**, **Monitor**, **Reperibilità**, **Eventi di sicurezza** e **SLOs**. Vedi [Regole di notifica](/docs/workspace-connections/slack#regole-di-notifica) per tutti i dettagli su condizioni e regole.

- **Stanze esistenti**: inserisci nomi di stanza, alias (`#ops:matrix.internal.gov`) o ID canonici (`!roomid:matrix.internal.gov`) separati da virgole.
- **Stanze incidenti automatiche**: OneUptime crea una stanza Matrix per ogni incidente, avviso, episodio o evento di manutenzione usando la visibilità predefinita delle stanze del progetto (per impostazione predefinita privata, solo su invito), invita i referenti che hanno collegato il proprio account Matrix e aggiunge un pulsante **Apri in Matrix** e una scheda dei membri **Stanza Matrix** nella pagina del record.
- **Argomenti delle stanze**: una stanza che OneUptime crea per un incidente, un avviso, un episodio o un evento di manutenzione dice nel suo argomento a che punto è il record, e cambia con esso, come fa l'argomento di un canale Slack: vedi [Argomenti dei canali](/docs/workspace-connections/slack#argomenti-dei-canali). Per lasciare l'argomento alle persone, disattiva **Mantieni aggiornato l'argomento del canale** in **Altri campi** nel passaggio **Destinazione** della regola.
- **Descrizioni lunghe**: il messaggio che annuncia un record contiene tutta la sua descrizione. Per tenere quelle lunghe fuori da una stanza, scegli **Prime righe** o **Nessuna descrizione** sotto **Descrizione nei messaggi** nella regola: vedi [Descrizioni nei messaggi](/docs/workspace-connections/slack#descrizioni-nei-messaggi).
- **Messaggi formattati**: OneUptime pubblica ogni aggiornamento sia come testo semplice (`body`) sia come HTML sanitizzato `org.matrix.custom.html` (`formatted_body`), neutralizzando `@room` nei titoli o nelle descrizioni degli incidenti citati, così che un testo non attendibile non notifichi mai un'intera stanza.

## Comandi bot e Appservice

Per consentire ai referenti di riconoscere, risolvere o commentare incidenti direttamente dalle stanze Matrix, registra OneUptime come Application Service (Appservice) Matrix su Synapse o Dendrite.

### Comandi e reazioni supportati

In qualsiasi stanza Matrix creata da o collegata a un incidente, un avviso, un episodio di incidenti o un episodio di avvisi:

| Azione in Matrix | Azione in OneUptime |
| --- | --- |
| `!ack` o `!acknowledge` | Riconosce l'incidente, l'avviso o l'episodio collegato a nome del mittente. |
| `!resolve` | Risolve l'incidente, l'avviso o l'episodio collegato a nome del mittente. |
| `!note <message>` | Aggiunge una nota interna privata all'incidente, avviso o episodio collegato. |
| `!help` | Pubblica l'elenco dei comandi supportati nella stanza. |
| Reagire con 👀 o 👍 | Riconosce l'incidente, l'avviso o l'episodio collegato. |
| Reagire con ✅ | Risolve l'incidente, l'avviso o l'episodio collegato. |

### Registrazione Appservice su Synapse

Genera `as_token` e `hs_token` casuali, salva il file di registrazione sul tuo host Synapse e inserisci lo stesso `hs_token` in **Altri campi** sotto **Impostazioni del progetto** > **Area di lavoro** > **Matrix**:

```yaml title="oneuptime-appservice.yaml"
id: oneuptime-matrix
url: "https://<your-oneuptime-host>/api/matrix/appservice/<your-project-id>"
as_token: "<random-64-char-as-token>"
hs_token: "<random-64-char-hs-token>"
sender_localpart: oneuptime-bot
namespaces:
  users: []
  aliases: []
  rooms: []
```

Richiama il file nel `homeserver.yaml` di Synapse sotto `app_service_config_files` e ricarica Synapse:

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime verifica il `hs_token` Appservice su ogni richiesta `PUT /_matrix/app/v1/transactions/:txnId` con un confronto a tempo costante, deduplica gli ID di transazione, ignora gli eventi inviati dal bot stesso per evitare cicli e applica i permessi di progetto dell'utente OneUptime collegato al mittente prima di modificare qualsiasi incidente o avviso.

## Rete, CA interna ed E2EE

- **Reti private e ambienti air-gapped**: OneUptime contatta direttamente il tuo homeserver Matrix via HTTPS. Nelle installazioni self-hosted che puntano a homeserver interni / RFC 1918, imposta `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` o aggiungi l'host del tuo homeserver a `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **PKI aziendale interna / CA personalizzata**: Se il tuo homeserver Matrix usa certificati emessi da un'autorità di certificazione interna, configura `ssl.trustedCaBundle` in Helm o `NODE_EXTRA_CA_CERTS` in Docker Compose. Il client Matrix in uscita di OneUptime considera automaticamente attendibile il bundle CA che hai configurato. Vedi [Installazione air-gapped](/docs/installation/air-gapped).
- **Crittografia end-to-end (E2EE)**: L'API Client-Server standard di Matrix invia eventi `m.room.message` in chiaro. Per le stanze degli incidenti, disattiva la crittografia nelle stanze degli incidenti create per OneUptime, così che il bot possa leggere e pubblicare in modo nativo senza gestire le chiavi dei dispositivi. Se la tua policy di sicurezza richiede E2EE su ogni stanza (ad esempio negli spazi Tchap o BwMessenger con regole rigide), colloca [Pantalaimon](https://github.com/matrix-org/pantalaimon) come reverse proxy compatibile con E2EE tra OneUptime e il tuo homeserver e punta l'**URL homeserver** di OneUptime su Pantalaimon.

## Risoluzione dei problemi

| Sintomo | Soluzione |
| --- | --- |
| **Testa la connessione** fallisce con `401` / `M_UNKNOWN_TOKEN` | Rigenera il token di accesso del bot sul tuo homeserver e riconnetti in **Impostazioni del progetto** > **Area di lavoro** > **Matrix**. |
| L'invio fallisce con `403` / `M_FORBIDDEN` | Invita l'utente bot nella stanza Matrix di destinazione, oppure verifica i livelli di permesso della stanza affinché il bot sia autorizzato a inviare eventi `m.room.message` e a invitare utenti. |
| Errore di certificato TLS sull'homeserver interno | Aggiungi il certificato della tua CA interna in `ssl.trustedCaBundle` (Helm) o `NODE_EXTRA_CA_CERTS` (Docker Compose) e riavvia OneUptime. |
| I comandi bot (`!ack`, `!resolve`, `!note`) non rispondono | Verifica che l'`url` e il `hs_token` Appservice coincidano con **Impostazioni del progetto** > **Area di lavoro** > **Matrix**, assicurati che Synapse possa raggiungere OneUptime in HTTPS e conferma che il referente abbia collegato il proprio ID utente Matrix in **Impostazioni utente** > **Area di lavoro** > **Matrix**. |
| Impossibile decifrare i messaggi | Le stanze degli incidenti in cui il bot pubblica direttamente devono essere non cifrate, oppure il traffico deve passare attraverso un daemon E2EE come Pantalaimon. |

## Passaggi successivi

:::cards
- [Slack](/docs/workspace-connections/slack): Guida completa alle condizioni delle regole di notifica dell'area di lavoro e ai riepiloghi.
- [Mattermost](/docs/workspace-connections/mattermost): Riferimento per l'integrazione chat self-hosted.
- [Installazione air-gapped](/docs/installation/air-gapped): Eseguire OneUptime offline con PKI interna e registry privati.
:::
