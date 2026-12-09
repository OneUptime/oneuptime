# Matrix

Connetti OneUptime a qualsiasi homeserver Matrix (Synapse, Dendrite, Conduit) e a ecosistemi sovrani come Element, Tchap e BwMessenger. Pubblica incidenti, avvisi, episodi, manutenzioni programmate, monitor, SLO e aggiornamenti di reperibilità nelle stanze Matrix, crea automaticamente stanze private per ogni incidente e agisci con comandi bot o reazioni.

:::cards
- [Connetti Matrix](#connetti-matrix): Crea un account bot sul tuo homeserver e connetti il progetto.
- [Connetti il tuo account](#connetti-il-tuo-account-matrix): Collega il tuo ID utente Matrix per eseguire comandi a tuo nome.
- [Regole di notifica](#regole-di-notifica): Pubblica in stanze esistenti o crea una stanza dedicata per ogni incidente.
- [Comandi bot e Appservice](#comandi-bot-e-appservice): Configura Synapse o Dendrite per `!ack`, `!resolve`, `!note` e reazioni.
- [Rete, CA interna ed E2EE](#rete-ca-interna-ed-e2ee): Rete self-hosted, CA personalizzata e crittografia delle stanze.
:::

## Come funziona

```mermaid title="Da un evento in OneUptime a una stanza Matrix"
flowchart TB
    event["Incidente, avviso o evento<br/>creato o aggiornato"] --> rules{"Regole di notifica<br/>corrispondenti"}
    rules -->|"Crea una stanza<br/>dedicata"| own["Stanza privata con<br/>referenti invitati"]
    rules -->|"Pubblica in stanze<br/>esistenti"| existing["Le tue stanze Matrix"]
    own --> message["Messaggio formattato via<br/>API Client-Server v3"]
    existing --> message
    message -->|"Il referente invia !ack,<br/>!resolve, !note o reagisce"| change["Appservice invia l'azione<br/>a OneUptime come utente"]
```

Due connessioni rendono possibile il flusso:

- **La connessione del progetto**, configurata una volta: un bot Matrix dedicato (es. `@oneuptime-bot:matrix.internal.gov`) con token cifrato a riposo su OneUptime. Pubblica messaggi, crea stanze e invita i referenti tramite `/_matrix/client/v3`.
- **La connessione personale**: ogni membro collega il proprio ID Matrix (`@alice:matrix.internal.gov`) tramite un link di verifica monouso ricevuto via messaggio diretto. Comandi e reazioni vengono eseguiti con i suoi permessi di progetto.

## Prima di iniziare

- **Ruolo richiesto:** **Project Owner**, **Project Admin** o **Project Member**. Per disconnettere occorre **Project Owner** o **Project Admin**.
- **Un homeserver Matrix** (Synapse, Dendrite, Conduit o un server Element, Tchap o BwMessenger) su cui creare un account bot e ottenere un token di accesso.
- **Stanze incidenti non cifrate** (consigliato per le stanze gestite dal bot) oppure un proxy locale come Pantalaimon se le policy impongono E2EE su tutte le stanze.

OneUptime comunica direttamente con il tuo homeserver Matrix senza relay cloud esterni.

## Connetti Matrix

:::steps
### Crea un account bot dedicato sull'homeserver

Registra un utente bot dedicato (es. `@oneuptime-bot:matrix.internal.gov`) e genera un token di accesso a lunga durata. Non riutilizzare un account personale.

### Invita il bot nelle stanze esistenti

Invita il bot in ogni stanza Matrix esistente in cui OneUptime deve pubblicare. Per le stanze create automaticamente, il bot è già il creatore e resta nella stanza.

### Verifica e connetti in OneUptime

Apri **Impostazioni del progetto** > **Area di lavoro** > **Matrix**. Fai clic su **Testa connessione** per verificare l'URL dell'homeserver (`https://matrix.internal.gov`) e il token tramite `/_matrix/client/v3/account/whoami` senza salvare. Poi fai clic su **Connetti Matrix**, inserisci URL e token ed espandi **Altri campi** se necessario:

- **Visibilità predefinita stanza**: **Privata (solo su invito)** (predefinita) o **Pubblica** per le stanze create automaticamente.
- **URL client web**: l'URL web di Element, Tchap o BwMessenger (`https://element.internal.gov`) per far aprire i link **Apri in Matrix** nel tuo client invece che su `matrix.to`.
- **Token HS Appservice**: il `hs_token` della registrazione Appservice per abilitare comandi bot e reazioni in ingresso.

Finché nessun workspace è collegato, la sezione **Area di lavoro** dei menu Incidenti, Avvisi, Manutenzione programmata, Monitor e Reperibilità contiene **Collega un'area di lavoro**, che porta anch'esso qui.

### Aggiungi una regola di notifica

Vai su **Incidenti** > **Area di lavoro** > **Matrix** (o Avvisi, Monitor, Reperibilità, Manutenzioni, Eventi di sicurezza o SLO) e crea una regola. La sezione **Area di lavoro** elenca solo gli spazi di chat che il tuo progetto ha collegato, quindi **Matrix** vi compare non appena è collegato. Vedi [Regole di notifica](#regole-di-notifica).
:::

Il token del bot e il `hs_token` Appservice sono cifrati solo sul server OneUptime e non vengono mai esposti al browser.

## Connetti il tuo account Matrix

Per eseguire comandi (`!ack`, `!resolve`, `!note`) a tuo nome ed essere invitato automaticamente nelle stanze degli incidenti, collega il tuo ID Matrix:

:::steps
### Richiedi un link di verifica

Apri **Impostazioni utente** > **Area di lavoro** > **Matrix**, fai clic su **Connetti il tuo account Matrix** e inserisci il tuo ID completo (`@alice:matrix.internal.gov`).

### Apri il link dai tuoi messaggi diretti Matrix

OneUptime invia un messaggio diretto con un link di verifica. Aprilo nello stesso browser entro 15 minuti.
:::

Ogni link è monouso, vincolato alla sessione browser che lo ha richiesto e scade dopo 15 minuti.

## Regole di notifica

Le regole Matrix supportano tutti e sette i prodotti sotto **Area di lavoro** > **Matrix**: **Incidenti**, **Avvisi**, **Manutenzione programmata**, **Monitor**, **Reperibilità**, **Eventi di sicurezza** e **SLO**. Vedi [Regole di notifica](/docs/workspace-connections/slack#regole-di-notifica).

- **Stanze esistenti**: inserisci nomi di stanza, alias (`#ops:matrix.internal.gov`) o ID canonici (`!roomid:matrix.internal.gov`) separati da virgole.
- **Stanze incidenti automatiche**: OneUptime crea una stanza per ogni incidente, avviso, episodio o evento di manutenzione, invita i referenti collegati e aggiunge il pulsante **Apri in Matrix** e la scheda **Stanza Matrix**.
- **Messaggi formattati**: OneUptime pubblica testo semplice (`body`) e HTML sanitizzato `org.matrix.custom.html` (`formatted_body`), neutralizzando `@room` nei testi citati.

## Comandi bot e Appservice

Per consentire ai referenti di confermare, risolvere o commentare incidenti da Matrix, registra OneUptime come Application Service (Appservice) su Synapse o Dendrite.

### Comandi e reazioni supportati

In qualsiasi stanza Matrix collegata a un incidente, avviso o episodio:

| Azione in Matrix | Azione in OneUptime |
| --- | --- |
| `!ack` / `!acknowledge` | Conferma l'incidente, l'avviso o l'episodio collegato a nome del mittente. |
| `!resolve` | Risolve l'incidente, l'avviso o l'episodio collegato a nome del mittente. |
| `!note <message>` | Aggiunge una nota interna privata all'incidente, avviso o episodio collegato. |
| `!help` | Pubblica l'elenco dei comandi supportati nella stanza. |
| 👀 / 👍 | Conferma l'incidente, l'avviso o l'episodio collegato. |
| ✅ | Risolve l'incidente, l'avviso o l'episodio collegato. |

### Registrazione Appservice su Synapse

Genera `as_token` e `hs_token` casuali, salva il file su Synapse e inserisci lo stesso `hs_token` in **Altri campi** sotto **Impostazioni del progetto** > **Area di lavoro** > **Matrix**:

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

Richiama il file in `homeserver.yaml` sotto `app_service_config_files` e riavvia Synapse:

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime verifica il `hs_token` a tempo costante su ogni `PUT /_matrix/app/v1/transactions/:txnId`, deduplica le transazioni, ignora i messaggi del bot per evitare cicli e applica i permessi del progetto dell'utente.

## Rete, CA interna ed E2EE

- **Reti private e ambienti air-gapped**: OneUptime contatta direttamente il tuo homeserver via HTTPS. Per indirizzi privati RFC 1918 imposta `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` o aggiungi l'host a `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **PKI aziendale interna / CA personalizzata**: Se l'homeserver usa una CA interna, configura `ssl.trustedCaBundle` in Helm o `NODE_EXTRA_CA_CERTS` in Docker Compose. Vedi [Installazione air-gapped](/docs/installation/air-gapped).
- **Crittografia end-to-end (E2EE)**: L'API Client-Server standard invia eventi `m.room.message` in chiaro. Disattiva la crittografia nelle stanze del bot oppure usa [Pantalaimon](https://github.com/matrix-org/pantalaimon) come proxy E2EE tra OneUptime e l'homeserver.

## Risoluzione dei problemi

| Sintomo | Soluzione |
| --- | --- |
| **Testa connessione** fallisce con `401` / `M_UNKNOWN_TOKEN` | Rigenera il token del bot sull'homeserver e riconnetti in **Impostazioni del progetto** > **Area di lavoro** > **Matrix**. |
| L'invio fallisce con `403` / `M_FORBIDDEN` | Invita il bot nella stanza e verifica i livelli di permesso per inviare messaggi e invitare utenti. |
| Errore di certificato TLS sull'homeserver interno | Aggiungi la CA interna in `ssl.trustedCaBundle` (Helm) o `NODE_EXTRA_CA_CERTS` (Docker Compose) e riavvia OneUptime. |
| I comandi (`!ack`, `!resolve`, `!note`) non rispondono | Verifica che `url` e `hs_token` coincidano, che Synapse raggiunga OneUptime in HTTPS e che l'utente abbia collegato il proprio ID in **Impostazioni utente** > **Area di lavoro** > **Matrix**. |
| Impossibile decifrare i messaggi | Le stanze gestite direttamente dal bot devono essere non cifrate oppure passare attraverso un proxy E2EE come Pantalaimon. |

## Passaggi successivi

:::cards
- [Slack](/docs/workspace-connections/slack): Guida completa a condizioni e riepiloghi delle regole dello spazio di lavoro.
- [Mattermost](/docs/workspace-connections/mattermost): Riferimento per l'integrazione chat self-hosted.
- [Installazione air-gapped](/docs/installation/air-gapped): Eseguire OneUptime offline con PKI interna e registry privati.
:::
