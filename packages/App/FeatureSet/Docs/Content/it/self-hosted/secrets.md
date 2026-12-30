# Segreti

Un OneUptime self-hosted conserva le credenziali memorizzate cifrate con una sola chiave, `ENCRYPTION_SECRET`. Tienine una copia insieme ai tuoi backup: un backup ripristinato senza di essa legge come vuota ogni credenziale che contiene. Questa pagina elenca ogni segreto di un'installazione, cosa protegge, cosa si rompe cambiandolo e come cambiarlo.

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): Cosa protegge, e dove si imposta.
- [Come OneUptime lo controlla](#come-oneuptime-lo-controlla): Un testo noto nel database, letto a ogni avvio.
- [Quando non corrisponde](#quando-encryption_secret-non-corrisponde-al-database): Reimpostalo sul valore con cui sono stati scritti i dati.
- [Ruotare ENCRYPTION_SECRET](#ruotare-encryption_secret): Un comando su Docker Compose, un Job su Kubernetes.
- [Gli altri segreti](#gli-altri-segreti): La chiave del cluster, le chiavi delle sonde e dei Runner, le password degli archivi di dati, le chiavi VAPID e Let's Encrypt.
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET` cifra ogni credenziale che OneUptime memorizza: le impostazioni SMTP, Twilio e del fornitore di email del server, i client secret del single sign-on, i segreti dei monitor, le variabili dei flussi di lavoro, i token delle integrazioni e le chiavi private dei certificati che OneUptime ottiene da Let's Encrypt. È anche la chiave di ogni hash delle password, e dell'hash con cui viene cercata ogni chiave API, di sonda, di Runner, di agente e di acquisizione.

| Installazione | Dove si imposta |
| --- | --- |
| Docker Compose | `ENCRYPTION_SECRET` in `config.env`. `npm start` gli dà un valore casuale su una nuova installazione. |
| Kubernetes | `encryptionSecret` nei tuoi valori Helm, oppure la chiave `encryption-secret` del Secret `<release>-secrets` creato dal chart, oppure `externalSecrets.encryptionSecret` per un tuo Secret. |

Non cambiarlo mai modificando solo il valore su un'installazione che memorizza credenziali: ognuna di esse risulterebbe allora vuota. [Ruotalo](#ruotare-encryption_secret) invece.

## Come OneUptime lo controlla

Il database conserva un testo noto, cifrato con `ENCRYPTION_SECRET` la prima volta che OneUptime si avvia. Ogni avvio lo legge, con una sola decifratura:

- **Si decifra**: niente da dire.
- **Non si decifra**: OneUptime non si avvia, così nulla viene scritto con la chiave sbagliata. Il suo log dice perché, in una riga a qualsiasi `LOG_LEVEL` tranne `OFF`, e lo dicono anche `npm run doctor` e `diagnose.sh`.

Un'installazione che eseguiva una release precedente a questo controllo non ha ancora un testo noto. Il suo primo avvio legge invece un campione delle credenziali che memorizza, e scrive il testo noto solo quando ognuna di esse si decifra con `ENCRYPTION_SECRET`. Quando non è così, la pagina **Integrità di OneUptime** dell'Admin Dashboard e il log dicono che `ENCRYPTION_SECRET` non è la chiave, e OneUptime si avvia comunque.

`npm run restore` controlla un backup allo stesso modo prima di cambiare qualsiasi cosa, e il ripristino dell'Enterprise Edition ti chiede di spuntare una casella prima di ripristinare un backup fatto con un altro `ENCRYPTION_SECRET`.

## Quando ENCRYPTION_SECRET non corrisponde al database

OneUptime dice:

> ENCRYPTION_SECRET non è la chiave con cui è stato cifrato questo database: le credenziali memorizzate risultano vuote, gli accessi con password non riescono e le chiavi API, le chiavi delle sonde e le chiavi di acquisizione non corrispondono.

Succede quando `ENCRYPTION_SECRET` è cambiato dopo che i dati sono stati scritti: un trasferimento su un nuovo server con un nuovo `config.env`, un backup ripristinato su un'altra installazione, una reinstallazione Helm che ha creato un nuovo Secret `<release>-secrets`, o un errore di battitura.

:::steps
### Trovare il valore con cui sono stati scritti i dati

Cercalo nel tuo backup di `config.env`, nel tuo archivio di segreti o nel Secret della release che ha scritto i dati:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

Sull'[avvio rapido autonomo](/docs/installation/docker-compose#avvio-rapido-autonomo-senza-clonazione-senza-nodejs), cerca nel tuo backup del suo `.env`, se impostava `ENCRYPTION_SECRET`, o in `oneuptime-secrets.tar`, [il suo backup](/docs/installation/docker-compose#fare-il-backup-dellavvio-rapido) del volume `server-secrets`, dove l'avvio rapido tiene la chiave. Questo comando la stampa dal backup:

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### Reimpostare ENCRYPTION_SECRET su quel valore

Con Docker Compose, mettilo in `config.env` ed esegui `npm start`. Con Kubernetes, imposta su di esso `encryptionSecret` (o il Secret che dai al chart) ed esegui `helm upgrade`. Quando `ENCRYPTION_SECRET_FILE` indica un file, OneUptime legge invece la chiave da quel file, e solo all'avvio: metti il valore in quel file, o nell'archivio di segreti da cui proviene, poi riavvia OneUptime (`npm start`, o `kubectl rollout restart deployment -n <namespace>`).

Sull'avvio rapido autonomo, mettilo in `ENCRYPTION_SECRET` nel `.env` accanto a `compose.quickstart.yml` ed esegui `docker compose -f compose.quickstart.yml up -d --force-recreate app ingress`: il suo `init-secrets` lo scrive nel volume `server-secrets` prima che OneUptime parta.
:::

Senza quel valore, le credenziali memorizzate non possono essere rilette. Per avviare comunque OneUptime con la chiave che ha, imposta `ALLOW_ENCRYPTION_SECRET_MISMATCH=true`: in `config.env` con Docker Compose, oppure nell'`extraEnv` del chart con Kubernetes:

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

Sull'avvio rapido autonomo, imposta `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` nel `.env` accanto a `compose.quickstart.yml`, poi esegui `docker compose -f compose.quickstart.yml up -d`.

OneUptime allora si avvia, dice a ogni avvio che la chiave non corrisponde, e da quel momento cifra ciò che scrive con la chiave che ha. Inserisci di nuovo ogni credenziale memorizzata, e crea nuove chiavi API, di sonda e di acquisizione. Togli l'impostazione appena `ENCRYPTION_SECRET` è giusto: un insieme di valori sotto due chiavi è più difficile da recuperare di ciascuna delle due. Quando la chiave con cui sono stati scritti i dati è persa per sempre, concludi invece con un passaggio deliberato: rendi la chiave che OneUptime ha quella del database. Ti chiede di digitare `adopt`, scrive il controllo della chiave del database con quella chiave, così che OneUptime la controlli di nuovo a ogni avvio, ed elenca i valori memorizzati che ancora non si decifrano con essa, per tabella, colonna e riga: sono le credenziali da inserire di nuovo. Poi togli l'impostazione, e il risultato **Segreto di crittografia** di **Integrità di OneUptime** scompare:

:::tabs
@tab Docker Compose
Dalla cartella in cui è stato installato OneUptime, guarda prima cosa elenca, poi rendi la chiave quella del database:

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

Poi togli `ALLOW_ENCRYPTION_SECRET_MISMATCH` da `config.env` ed esegui `npm start`.
@tab Kubernetes
Premi **Adotta ENCRYPTION_SECRET** su quel risultato. Su un database grande il suo elenco può fermarsi dopo 20 secondi: l'esecuzione di prova in un pod dell'app elenca ogni valore, e non cambia nulla:

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

Poi togli `ALLOW_ENCRYPTION_SECRET_MISMATCH` da `extraEnv` ed esegui `helm upgrade`.
:::

Sull'avvio rapido autonomo, premi **Adotta ENCRYPTION_SECRET** su quel risultato, poi togli `ALLOW_ENCRYPTION_SECRET_MISMATCH` dal `.env` accanto a `compose.quickstart.yml` ed esegui `docker compose -f compose.quickstart.yml up -d`.

## Ruotare ENCRYPTION_SECRET

Ruota `ENCRYPTION_SECRET` quando è ancora il segnaposto distribuito con `config.example.env`, o quando potrebbe essere trapelato. Una rotazione esegue OneUptime con la nuova chiave come `ENCRYPTION_SECRET` e quella vecchia come `ENCRYPTION_SECRET_PREVIOUS`, poi cifra di nuovo ogni valore memorizzato con la nuova chiave:

- Finché `ENCRYPTION_SECRET_PREVIOUS` è impostato, OneUptime legge ciò che ha cifrato una qualsiasi delle due chiavi e scrive solo con quella nuova, quindi continua a funzionare per tutto il tempo, e un pod riavviato nel frattempo legge tutto.
- Ogni credenziale memorizzata viene decifrata con la chiave che l'ha scritta e cifrata di nuovo, tabella per tabella, a piccoli lotti. Gli hash di ricerca delle chiavi di sonde, Runner, agenti, acquisizione, monitor e flussi di lavoro vengono rigenerati dalle chiavi stesse, quindi queste continuano a funzionare.
- Password, chiavi API, la chiave API master, i bearer token SCIM e i segreti dei feed di blocklist sono conservati solo come hash della chiave, mai come testo, quindi non possono essere cifrati di nuovo. Finché `ENCRYPTION_SECRET_PREVIOUS` è impostato, ognuno continua a funzionare, e viene rigenerato con la nuova chiave la prima volta che viene usato.
- Ogni utente viene disconnesso, perché i token di accesso sono firmati con `ENCRYPTION_SECRET`, e ogni codice di backup a due fattori smette di funzionare: gli utenti accedono di nuovo e creano nuovi codici di backup. Smettono di funzionare anche i link di reimpostazione della password e di verifica già inviati.
- Le eccezioni, i rilevamenti di sicurezza e gli episodi aperti da incidenti e avvisi privati sono raggruppati in base a impronte create con `ENCRYPTION_SECRET`: quelli che arrivano dopo la rotazione avviano nuovi gruppi invece di unirsi a quelli di prima. Una ricerca delle riproduzioni delle sessioni di un utente finale trova le sessioni registrate prima della rotazione solo finché `ENCRYPTION_SECRET_PREVIOUS` è impostato. Una richiesta di cancellazione per utente cancella le sessioni della persona di prima e di dopo la rotazione, qualunque delle sue chiavi indichi.
- I backup fatti prima della rotazione si ripristinano solo con la vecchia chiave. Conservala insieme a essi.

Un'esecuzione di prova non cambia nulla: conta le righe che contengono valori cifrati, controlla che un loro campione si decifri con la vecchia chiave, ed elenca le chiavi API e i token SCIM non ancora rigenerati, e quanti utenti non hanno effettuato l'accesso da allora. Una rotazione che si ferma a metà, per qualsiasi motivo, si esegue di nuovo allo stesso modo, e riprende: ciò che ha già cifrato di nuovo si legge con la nuova chiave e viene lasciato com'è.

:::tabs
@tab Docker Compose
:::steps
### Vedere cosa fa una rotazione

Dalla cartella in cui è stato installato OneUptime:

```bash
npm run rotate-encryption-secret
```

Si ferma, senza cambiare nulla, quando `ENCRYPTION_SECRET` non è la chiave con cui è stato cifrato il database.

### Ruotare con un solo comando

```bash
npm run rotate-encryption-secret -- --apply
```

Chiede conferma prima di iniziare. Poi copia `config.env` accanto a sé, dà a `ENCRYPTION_SECRET` un nuovo valore casuale e a `ENCRYPTION_SECRET_PREVIOUS` quello vecchio, riavvia OneUptime con entrambi, e cifra di nuovo ogni valore memorizzato con la nuova chiave.

Quando `ENCRYPTION_SECRET` viene letto da un file (`ENCRYPTION_SECRET_FILE`), `npm run rotate-encryption-secret -- --apply` non cambia nulla e stampa i passaggi per ruotarlo senza mettere nessuna delle due chiavi in `config.env`: copia la chiave attuale in un secondo file di segreti, montalo per l'app, imposta `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` sul suo percorso, metti una nuova chiave (`openssl rand -hex 32`) nel file indicato da `ENCRYPTION_SECRET_FILE`, poi esegui di nuovo `npm run rotate-encryption-secret -- --apply`. Quando alla rotazione non restano più chiavi API o token SCIM da rigenerare, togli `ENCRYPTION_SECRET_PREVIOUS_FILE` da `config.env`, elimina il file della vecchia chiave ed esegui `npm start`.

### Togliere la vecchia chiave da config.env

Esegui di nuovo `npm run rotate-encryption-secret` di tanto in tanto. Quando non elenca più chiavi API o token SCIM da rigenerare, o hai creato nuove chiavi per quelli che elenca, togli `ENCRYPTION_SECRET_PREVIOUS` da `config.env` ed esegui `npm start`. Un utente che a quel punto non ha ancora effettuato l'accesso accede dopo aver reimpostato la password. Finché la rotazione non è terminata, OneUptime non si avvia senza la vecchia chiave: rimettila ed esegui di nuovo la rotazione.
:::
@tab Kubernetes
:::steps
### Tenere la vecchia chiave in un Secret

Copia il valore con cui gira la release in un Secret a sé. Con il Secret del chart stesso:

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

Con la chiave in un file indicato da `ENCRYPTION_SECRET_FILE` (per esempio montato da un volume CSI di Secrets Store), non hai bisogno di copiare la vecchia chiave in un Secret Kubernetes: salva la vecchia chiave in un secondo file nello stesso archivio dei segreti (come `/mnt/secrets/encryption-secret-previous`) e, nel passaggio successivo, punta `encryptionSecretRotation.previousSecret.file` a quel file.

### Eseguire i pod con entrambe le chiavi

Imposta la nuova chiave (`encryptionSecret`, o il Secret indicato da `externalSecrets.encryptionSecret`), indica quella vecchia, ed esegui l'aggiornamento:

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

Attendi che ogni pod esegua la nuova release: un pod che gira ancora solo con la vecchia chiave scrive valori che la rotazione deve trovare di nuovo.

Con la chiave in un file, che ha la precedenza su `encryptionSecret`, lascia `encryptionSecret` com'è: punta `encryptionSecretRotation.previousSecret.file` al file montato che contiene la vecchia chiave (così viene impostato `ENCRYPTION_SECRET_PREVIOUS_FILE` e la vecchia chiave resta fuori dai Secret Kubernetes), aggiorna e attendi che ogni pod esegua la nuova release. Poi metti la nuova chiave nell'archivio dei segreti del file e riavvia i pod, che leggono il file solo all'avvio: `kubectl rollout restart deployment -n <namespace>`. Il Job di rotazione monta gli stessi volumi comuni a tutto il chart e legge entrambi i file:

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### Eseguire il Job di rotazione

Aggiorna ancora una volta con `encryptionSecretRotation.runJob: true`. Il Job `<release>-rotate-encryption-secret-<revision>` cifra di nuovo ogni valore memorizzato con la nuova chiave. Il suo log dice cosa ha fatto, ed elenca le chiavi API e i token SCIM non ancora rigenerati:

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

Quando non riesce, aggiorna di nuovo per eseguirlo di nuovo: riprende da dove era arrivato.

### Togliere la vecchia chiave dalla release

Quando il log del Job, o di una sua esecuzione successiva, non elenca più chiavi API o token SCIM da rigenerare, reimposta `runJob` su `false`, svuota `encryptionSecretRotation.previousSecret` ed esegui l'aggiornamento. Finché la rotazione non è terminata, i pod non si avviano senza la vecchia chiave.
:::
:::

## Gli altri segreti

Nessuno di questi cifra ciò che OneUptime memorizza, quindi ciascuno può essere cambiato modificando solo l'impostazione, al costo indicato.

Finché `ONEUPTIME_SECRET` o `REGISTER_PROBE_KEY` non è impostato o è ancora un valore distribuito con il repository di OneUptime, o la password di un archivio di dati lo è ancora, la pagina **Integrità di OneUptime** dell'Admin Dashboard lo dice, indicando l'impostazione e mai il suo valore.

### ONEUPTIME_SECRET

La chiave del cluster che i servizi di OneUptime si presentano a vicenda. Su Docker Compose, imposta un nuovo valore in `config.env` ed esegui `npm start`, che ricrea ogni container con esso. Su Kubernetes, imposta `oneuptimeSecret` (o `externalSecrets.oneuptimeSecret`) ed esegui l'aggiornamento: finché ogni pod non esegue la nuova release, le chiamate tra un pod vecchio e uno nuovo vengono rifiutate.

### REGISTER_PROBE_KEY

Ciò che una sonda presenta per registrarsi come sonda globale. Le sonde già registrate continuano a funzionare. Una sonda che esegui fuori dall'installazione si registra da quel momento con il nuovo valore: impostalo anche lì. Su Docker Compose, impostalo in `config.env` ed esegui `npm start`; su Kubernetes, imposta `registerProbeKey` (o `externalSecrets.registerProbeKey`) ed esegui l'aggiornamento.

### Chiavi delle sonde e dei Runner

Le sonde globali e il Runner inclusi presentano `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` e `GLOBAL_RUNNER_KEY`, e si registrano di nuovo con esse a ogni avvio: imposta un nuovo valore in `config.env` ed esegui `npm start`, senza interruzioni nel monitoraggio. Una sonda o un Runner aggiunti a un progetto hanno una chiave creata da OneUptime: il pulsante **Reimposta la chiave della sonda** nella pagina della sonda, o il pulsante **Reimposta la chiave del Runner** nella pagina del Runner, ne crea una nuova, che poi dai alla sonda o al Runner. Ruotare `ENCRYPTION_SECRET` fa continuare a funzionare ognuna di queste chiavi.

### Password degli archivi di dati

`DATABASE_PASSWORD` è quella di PostgreSQL, e PostgreSQL la prende solo quando crea il suo database: cambia prima la password in PostgreSQL (`ALTER USER`), poi imposta lo stesso valore in `config.env` ed esegui `npm start`. ClickHouse e Valkey eseguiti da Docker Compose prendono `CLICKHOUSE_PASSWORD` e `VALKEY_PASSWORD` a ogni avvio, quindi bastano un nuovo valore in `config.env` e `npm start`, e ClickHouse conserva i suoi dati. Un archivio di dati che OneUptime non esegue prende una nuova password prima dove viene gestito, poi nelle impostazioni di OneUptime o nei tuoi valori Helm.

### Chiavi VAPID

`VAPID_PUBLIC_KEY` e `VAPID_PRIVATE_KEY` (i valori `vapid` del chart) firmano le notifiche push dei browser. Una nuova coppia ferma ogni browser iscritto con quella vecchia: gli utenti riattivano le notifiche del browser. Impostale entrambe insieme, poi esegui `npm start` o l'aggiornamento.

### Chiave dell'account Let's Encrypt

`LETS_ENCRYPT_ACCOUNT_KEY` (il `letsEncrypt.accountKey` del chart, o `letsEncrypt.existingSecret`) è l'account con cui OneUptime ordina i certificati per i domini personalizzati. Se resta vuota, OneUptime ne crea una e la memorizza cifrata con `ENCRYPTION_SECRET`. Una nuova chiave è un nuovo account: i certificati già emessi continuano a funzionare, e i rinnovi vengono ordinati con il nuovo account.
