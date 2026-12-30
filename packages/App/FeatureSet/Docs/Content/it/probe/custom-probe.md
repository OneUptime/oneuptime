# Sonde personalizzate

Una sonda personalizzata è un piccolo agente che esegui nella tua rete. Controlla i monitor a cui la aggiungi, come siti web interni, API e server dietro il tuo firewall, e invia i risultati a OneUptime. Apre solo connessioni in uscita, via HTTPS, quindi nulla nella tua rete deve accettare connessioni da Internet. Per scegliere tra una sonda, un agente, un collector e un Runner, vedi [Quale usare?](/docs/introduction/which-one#sonda-agente-collector-o-runner).

:::cards
- [Come funziona](#come-funziona): Cosa fa la sonda e come OneUptime sa che è in funzione.
- [Installare una sonda](#installare-una-sonda): Crearla in OneUptime, avviarla con Docker, Docker Compose o Kubernetes e aggiungerla ai monitor.
- [Variabili d'ambiente](#variabili-dambiente): Ogni impostazione che la sonda legge, con il suo valore predefinito.
- [Diagnosticare una sonda disconnessa](#diagnosticare-una-sonda-disconnessa): Trovare dove si fermano le richieste della sonda a OneUptime.
:::

## Come funziona

```mermaid title="Cosa fa una sonda personalizzata"
sequenceDiagram
    participant P as Sonda personalizzata
    participant O as OneUptime
    P->>O: Sono in funzione<br/>(ogni minuto)
    P->>O: Quali miei monitor<br/>sono in scadenza?
    O-->>P: I monitor da controllare
    Note over P: Controlla ciascuno<br/>nella tua rete
    P->>O: Inviare i risultati
    Note over O: Aggiorna lo stato, apre<br/>incidenti o avvisi
```

- **La sonda si connette verso l'esterno.** Ogni richiesta va dalla sonda a `ONEUPTIME_URL` via HTTPS. Niente deve raggiungere la sonda dall'esterno della tua rete.
- **Controlla solo i propri monitor.** La sonda chiede a OneUptime i monitor a cui è aggiunta, controlla ciascuno quando è il momento e restituisce il risultato. OneUptime decide in base ai risultati se lo stato di un monitor cambia.
- **OneUptime verifica che sia in funzione.** Ogni richiesta della sonda conta come segno di vita, e la sonda ne invia almeno una al minuto. Dopo circa tre minuti senza nessuna, la sonda mostra **Disconnesso** e i suoi proprietari vengono avvisati. Una sonda senza proprietari avvisa i Proprietari del progetto. Per essere avvisati come per qualsiasi interruzione, con un solo incidente finché non torna, aggiungete un [monitor dello stato delle sonde](/docs/monitor/probe-status-monitor): **Monitora questa sonda**, nella pagina della sonda, ne crea uno.

## Prima di iniziare

- **Il piano Growth, su OneUptime Cloud.** Serve per creare una sonda. Un'installazione self-hosted non ha limiti di piano.
- **Il permesso di creare sonde.** Ce l'hanno i Proprietari del progetto, gli Amministratori del progetto e i Membri del progetto, e anche chiunque abbia un ruolo che permette di creare sonde.
- **Una macchina nella rete da monitorare.** Le servono Docker, Docker Compose o Kubernetes, un percorso verso i servizi che la sonda controllerà e HTTPS in uscita verso `ONEUPTIME_URL`. L'HTTPS in uscita verso internet è facoltativo: vedi [Quando una sonda perde l'accesso a internet](#quando-una-sonda-perde-laccesso-a-internet).

## Installare una sonda

:::steps
### Creare la sonda

Apri **Monitor → Impostazioni → Sonde** e fai clic su **Crea: Sonda**. Dalle un **Nome** e una **Descrizione**: sono obbligatori entrambi. **Altri campi** contiene il **Logo della sonda**, **Aggiungi ai nuovi monitor**, che fa partire ogni nuovo monitor con questa sonda selezionata, e le **Etichette**.

In un OneUptime self-hosted, un amministratore master può invece creare una sonda globale, che ogni progetto può usare, nell'Admin Dashboard in **Impostazioni > Sonde globali**. Lì, **Aggiungi ai nuovi monitor**, in **Altri campi**, parte attivo: i nuovi monitor partono con la sonda selezionata, tranne in un progetto che ha disattivato **Aggiungi le sonde globali ai nuovi monitor** in questa pagina. Per mettere la sonda sui monitor già esistenti, scegli **Aggiungi ai monitor esistenti** nel suo menu, che dice quanti monitor sono prima di aggiungere la sonda. La aggiunge a ogni monitor controllato da una sonda, ma non in quei progetti, e non a un monitor creato per un dispositivo di rete, che mantiene la sonda del suo dispositivo. Un monitor da cui qualcuno ha rimosso la sonda la riceve di nuovo.

### Copiare ID e chiave

La sonda ha bisogno del suo ID e della sua chiave per connettersi. Per copiarli, apri il menu della sonda nella tabella **Sonde personalizzate** e scegli **Mostra ID e chiave**. Chiunque veda la tabella può copiare l'ID di una sonda; la chiave viene mostrata solo ai Proprietari del progetto e agli Amministratori del progetto, che vedono **Mostra ID e chiave** dove gli altri vedono **Mostra ID**.

I Proprietari del progetto e gli Amministratori del progetto possono anche fare clic sulla sonda: la scheda **Set up your Custom Probe** della sua pagina mostra il comando Docker con ID e chiave già inseriti.

### Avviare la sonda

Avviala sulla macchina scelta, con l'ID e la chiave della sonda. Se ospiti OneUptime in proprio, imposta `ONEUPTIME_URL` sull'URL della tua installazione invece di `https://oneuptime.com`.

Ogni istanza di OneUptime serve lo script di installazione della propria release: il comando qui sotto lo scarica da `https://oneuptime.com`, quindi su un'istanza self-hosted sostituisci questo indirizzo con il tuo URL. Lo script di installazione viene prima salvato come `install.sh`, così puoi leggerlo prima di eseguirlo.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
    network_mode: host
    restart: unless-stopped
```

Poi avviala con `docker compose up -d`.
@tab Kubernetes
Metti prima la chiave della sonda in un Secret, così che il Deployment non la contenga:

```bash
kubectl create secret generic oneuptime-probe --from-literal=PROBE_KEY=<probe-key>
```

```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```

Poi applicala con `kubectl apply -f oneuptime-probe.yaml`.
@tab install.sh
```bash
curl -fsSL https://oneuptime.com/install/probe -o install.sh
ONEUPTIME_URL=https://oneuptime.com \
  PROBE_ID=<probe-id> \
  PROBE_KEY=<probe-key> \
  bash install.sh
```
:::

La rete dell'host (`--network host`, `network_mode: host`) permette alla sonda di usare la rete dell'host stesso, IPv6 compreso. Leggi [Monitorare destinazioni IPv6](#monitorare-destinazioni-ipv6) prima di avviarla senza la rete dell'host.

Ogni configurazione riavvia la sonda dopo un crash e dopo il riavvio del suo host: Docker e Docker Compose con la policy di riavvio `unless-stopped`, che imposta anche lo script di installazione, e Kubernetes con il suo Deployment. Una sonda avviata con un comando più vecchio, senza `--restart`, resta ferma dopo un riavvio: assegnale la policy con `docker update --restart unless-stopped oneuptime-probe`.

Ogni configurazione avvia la sonda dall'immagine della versione eseguita da questo OneUptime, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, come fanno lo script di installazione e il comando nella pagina della sonda, così la sonda esegue ogni controllo che OneUptime le affida. Questa documentazione indica la versione dell'istanza di OneUptime che la serve: su un OneUptime self-hosted, aprila lì, oppure copia il comando dalla pagina della sonda.

Senza la rete dell'host, come nel Deployment Kubernetes qui sopra o con Docker su una rete bridge, i controlli della sonda lasciano la macchina dall'indirizzo proprio dell'host, che la sonda non vede dal suo container. `PROBE_HOST_IP_ADDRESSES` le indica quell'indirizzo, così che [Eventi di sicurezza](/docs/telemetry/security-events) riconosca le interrogazioni, le scoperte e i controlli dei monitor della sonda come lavoro suo. Il Deployment Kubernetes lo imposta da `status.hostIPs`, che contiene i due indirizzi di un nodo dual-stack; su Kubernetes precedenti alla 1.29, usa `status.hostIP`. Su una rete bridge Docker, indica tu l'indirizzo dell'host, per esempio `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

Il Deployment Kubernetes imposta anche `enableServiceLinks: false`. Altrimenti Kubernetes dà alla sonda una variabile per ogni Service del suo namespace, e uno chiamato `redis`, `database` o `clickhouse` le dà un valore come `REDIS_PORT=tcp://10.96.12.7:6379` con il nome di un'impostazione di OneUptime: la sonda lo ignora e lo dice nel suo log. Kubernetes riavvia la sonda quando `/status/live` smette di rispondere, e la considera pronta quando `/status/ready` dice che si è connessa a OneUptime.

Questo esegue ogni tipo di monitor tranne quelli sintetici. Per quelli la sonda ha bisogno di un `browser-runner` accanto a sé, che lo script di installazione avvia a sua volta: vedi [Eseguire i monitor sintetici](#eseguire-i-monitor-sintetici).

### Verificare che si connetta

Entro un paio di minuti, lo **Stato** della sonda nella tabella **Sonde personalizzate** indica **Connesso**. Se indica ancora **Disconnesso**, il log della sonda dice perché: vedi [Diagnosticare una sonda disconnessa](#diagnosticare-una-sonda-disconnessa).

### Far controllare un monitor dalla sonda

Una sonda controlla solo i monitor a cui è aggiunta. Un nuovo monitor sceglie le sue sonde nel passaggio **Sonde e intervallo** di **Crea monitor**. Per un monitor esistente, aprilo e vai su **Configurazione → Sonde e intervallo**. La pagina ha tre schede:

- **Intervallo di monitoraggio**: ogni quanto ciascuna sonda del monitor lo controlla. Scegli un intervallo e viene salvato subito. I monitor sintetici, Custom Code e di certificato SSL sono offerti ogni 5 minuti o più; uno che ha già un intervallo più breve, o una pianificazione impostata tramite l'API, la mantiene e la mostra nell'elenco.
- **Sonde**: fai clic su **Aggiungi sonda** e scegli la tua sonda personalizzata. Perché una sonda smetta di controllare questo monitor, disattivala con **Modifica** nel menu della riga, oppure elimina la riga.
- **Accordo tra sonde**: quante sonde del monitor devono vedere lo stesso risultato prima che il suo stato cambi, inserito nella frase «Cambia lo stato di questo monitor quando ... sonde concordano». Lascia la casella vuota per tutte. Partecipano solo le sonde attive e connesse, quindi anche un numero più alto significa tutte. Una sonda che da 15 minuti o più non riesce a controllare questo monitor, come una senza browser con un monitor sintetico, non partecipa finché non controlla di nuovo il monitor. Il numero viene salvato quando lasci la casella o premi **Enter**.

I monitor che le sonde non controllano (Manuale, Richiesta in arrivo, Email in arrivo, Server, Dispositivo di rete e i monitor di telemetria) non hanno la pagina Sonde e intervallo.
:::

> [!TIP]
> Una sonda che deve controllare indirizzi privati, come `http://10.0.0.5/health`, ha bisogno di `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. Le sonde rifiutano gli indirizzi privati finché non li consenti: vedi [Accesso alla rete privata](/docs/self-hosted/private-network-access). Se non ti serve la raccolta passiva di Syslog o flussi sulle porte dell'host, imposta `PROBE_SYSLOG_RECEIVER_ENABLED=false` e `PROBE_NETFLOW_RECEIVER_ENABLED=false` (oppure usa lo script `/install/probe` del tuo server, che li disattiva per impostazione predefinita).

## Eseguire i monitor sintetici

La sonda non ha browser propri. I [monitor sintetici](/docs/monitor/synthetic-monitor) vengono eseguiti in un secondo container accanto a essa, il `browser-runner` (`oneuptime/browser-runner`), che contiene Chromium e Firefox. Senza, la sonda controlla tutti gli altri tipi di monitor, ma un monitor sintetico che nessun'altra sonda controlla non viene controllato affatto: la sua pagina lo dice e i suoi proprietari vengono avvisati una volta. Lo script di installazione avvia un `browser-runner` accanto alla sonda. Con gli altri metodi, configura la sonda così:

:::tabs
@tab Docker
Avvia il `browser-runner`:

```bash
docker run --name oneuptime-browser-runner --network host --restart unless-stopped \
  --user 65532:65532 \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner \
  -d oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
```

Poi rimuovi la sonda con `docker rm -f oneuptime-probe` ed eseguila di nuovo con tre righe in più:

```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -v oneuptime-browser-runner-key:/run/oneuptime-browser-runner:ro \
  -e PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100 \
  -e PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - PROBE_BROWSER_RUNNER_URL=http://127.0.0.1:4100
      - PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner:ro
    network_mode: host
    restart: unless-stopped

  browser-runner:
    image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
    user: "65532:65532"
    volumes:
      - browser-runner-key:/run/oneuptime-browser-runner
    network_mode: host
    restart: unless-stopped

volumes:
  browser-runner-key:
```

Poi avvia entrambi con `docker compose up -d`.
@tab Kubernetes
Aggiungi il `browser-runner` al pod della sonda in `oneuptime-probe.yaml`, e queste righe al container della sonda stessa:

```yaml title="oneuptime-probe.yaml"
spec:
  template:
    spec:
      containers:
        - name: oneuptime-probe
          env:
            - name: PROBE_BROWSER_RUNNER_URL
              value: "http://127.0.0.1:4100"
            - name: PROBE_BROWSER_RUNNER_KEY_FILE
              value: "/run/oneuptime-browser-runner/key"
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
              readOnly: true
        - name: browser-runner
          image: oneuptime/browser-runner:{{PROBE_IMAGE_TAG}}
          securityContext:
            runAsUser: 65532
            runAsGroup: 65532
          resources:
            requests:
              memory: 256Mi
            limits:
              memory: 2Gi
          volumeMounts:
            - name: browser-runner-key
              mountPath: /run/oneuptime-browser-runner
      volumes:
        - name: browser-runner-key
          emptyDir:
            medium: Memory
```

Poi applicalo con `kubectl apply -f oneuptime-probe.yaml`. Con il suo limite di memoria di 2Gi, `browser-runner` esegue un controllo sintetico alla volta: [Monitor sintetico](/docs/monitor/synthetic-monitor#limiti) dice cosa serve per eseguirne di più insieme.
@tab install.sh
Lo script di installazione avvia entrambi. Per una sonda installata prima di OneUptime 18.8, esegui di nuovo `install.sh` con lo stesso ID e la stessa chiave: aggiunge `browser-runner` e mantiene le impostazioni nel `.env` della sonda.
:::

Il `browser-runner` è in ascolto solo su `127.0.0.1` e accetta un controllo solo con la chiave che scrive nella cartella condivisa a ogni avvio, quindi lo usa soltanto la sonda. Viene eseguito con l'utente della sonda, `65532`, così la sonda può leggere la chiave.

Se un altro programma usa la porta 4100, come su un server che esegue OneUptime stesso, imposta `PORT` di `browser-runner` su una porta libera, e la stessa porta in `PROBE_BROWSER_RUNNER_URL`. Lo script di installazione accetta `PROBE_BROWSER_RUNNER_PORT`. Se la sonda passa [da un proxy](#connettersi-tramite-un-proxy), dai a `browser-runner` gli stessi `HTTP_PROXY_URL`, `HTTPS_PROXY_URL` e `NO_PROXY`: anche i suoi browser passano dal proxy.

:::details Una seconda sonda globale con Docker Compose
Docker Compose avvia un `browser-runner`, per `probe-1`. Se esegui anche `probe-2` di `docker-compose.base.yml`, dagliene uno suo in `docker-compose.override.yml`, poi esegui `npm start`:

```yaml title="docker-compose.override.yml"
services:
  probe-2:
    image: oneuptime/probe:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: probe-2
    environment:
      PROBE_BROWSER_RUNNER_URL: http://127.0.0.1:4101
      PROBE_BROWSER_RUNNER_KEY_FILE: /run/oneuptime-browser-runner/key
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

  browser-runner-2:
    image: oneuptime/browser-runner:${APP_TAG}
    extends:
      file: ./docker-compose.base.yml
      service: browser-runner
    environment:
      PORT: 4101
    volumes:
      - browser-runner-2-key:/run/oneuptime-browser-runner

volumes:
  browser-runner-2-key:
```
:::

## Che cosa serve a una sonda per il ping

L'immagine della sonda viene eseguita con l'utente `65532`, non come root. Docker, e Kubernetes con la maggior parte dei runtime di container, dà a un container la capability `NET_RAW`, e l'immagine la passa a `ping`, al rilevamento della rete e alle catture di pacchetti. A una sonda avviata con uno dei comandi qui sopra non serve altro.

Una sonda che non può eseguire il ping lo dice nella sua pagina, in **Autocontrolli**, con il motivo. Le serve una di queste cose:

- **La capability `NET_RAW`.** Aggiungila con `--cap-add NET_RAW` in Docker, `cap_add` in Docker Compose o `securityContext.capabilities.add` in Kubernetes. Con una versione di Docker precedente alla 26, ometti `no-new-privileges`: nega la capability a qualsiasi utente diverso da root.
- **Un `net.ipv4.ping_group_range` che includa il suo utente.** Con la rete dell'host conta il valore dell'host: `sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"`. In Kubernetes, impostalo in `securityContext.sysctls` del pod della sonda. Basta per i monitor Ping e IP e per il rilevamento, non per le catture di pacchetti.

Un ricevitore su una porta inferiore a 1024, come UDP 162 per i trap SNMP, ha bisogno allo stesso modo della capability `NET_BIND_SERVICE`, oppure di un `net.ipv4.ip_unprivileged_port_start` non superiore alla porta.

## Aggiornare una sonda

Una sonda esegue la versione dell'immagine da cui è stata avviata. Per aggiornarla, avviala di nuovo con lo stesso ID e la stessa chiave della sonda dall'immagine della versione eseguita da OneUptime, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. L'immagine `oneuptime/probe:release` è sempre la versione più recente, che può essere più recente di un OneUptime self-hosted.

La sonda di un server che segue il canale stabile può invece eseguire `oneuptime/probe:stable`, la release stabile più recente: vedi [Canali di release](/docs/installation/upgrading#canali-di-release).

Il [`browser-runner`](#eseguire-i-monitor-sintetici) accanto a una sonda proviene dalla stessa versione: aggiorna `oneuptime/browser-runner` insieme alla sonda, allo stesso modo. `update.sh` aggiorna entrambi.

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Poi esegui di nuovo il comando di [Avviare la sonda](#avviare-la-sonda).
@tab Docker Compose

Imposta l'`image` della sonda in `docker-compose.yml` su `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, poi:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Scrivi la stessa immagine in `oneuptime-probe.yaml`, così che applicare di nuovo il file la mantenga.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` si trova nella cartella della sonda, `./oneuptime-probe` a meno che tu non imposti `ONEUPTIME_PROBE_DIR`. Chiede a OneUptime quale versione esegue, avvia la sonda dall'immagine di quella versione e scrive la versione nel `.env` della sonda. Quando OneUptime non è raggiungibile, non cambia nulla e lo dice. Per una sonda installata prima che lo script di installazione scrivesse `update.sh`, esegui di nuovo `install.sh` con lo stesso ID e la stessa chiave.

Per mantenere la sonda sulla versione di OneUptime senza che nessuno esegua `update.sh`, imposta `ONEUPTIME_PROBE_DAILY_UPDATE=true` quando esegui `install.sh`: aggiunge `update.sh` al crontab dell'utente che lo esegue, una volta al giorno.
:::

La pagina della sonda mostra la versione che esegue, sotto **Stato della sonda**. Una sonda precedente alla 17.1.0 non può generare i codici di un [segreto di tipo codice monouso](/docs/monitor/monitor-secrets#accedere-con-un-codice-monouso): la sua pagina lo dice, e così il modulo di un monitor che controlla. Lo stesso vale per una sonda troppo vecchia per inviare il corpo della richiesta di un monitor API che sia un array JSON, un singolo valore o testo, o per chiedere la [risposta LDAP](/docs/monitor/port-monitor#server-di-directory) che un monitor porta richiede.

Una sonda su una versione successiva a quella di OneUptime, come una avviata da `oneuptime/probe:release` prima che un OneUptime self-hosted venisse aggiornato a quella versione, lo dice anche nella sua pagina, con l'immagine della versione di OneUptime da cui avviarla.

Quando una sonda resta indietro di una o più versioni principali rispetto a OneUptime, i suoi proprietari ricevono un avviso una volta, con ciò che le manca e un link a questa sezione; una sonda senza proprietari avvisa i Proprietari del progetto. Ricevono un nuovo avviso solo quando resta indietro rispetto a una versione principale successiva, o quando torna indietro dopo essere stata aggiornata. Ognuno sceglie come saperlo con **Sonda indietro di una versione principale**, in **Impostazioni utente → Impostazioni notifiche**: all'inizio via email. Una sonda indietro solo di versioni secondarie lo dice nella sua pagina, e nessuno riceve avvisi.

## Cosa invia una sonda quando comunica

Ogni richiesta inviata dalla sonda contiene il suo ID e la sua chiave, la versione che esegue e cosa sa fare, e una volta al minuto la sonda comunica gli indirizzi con cui si identifica e cosa è andato storto da quando ha comunicato l'ultima volta. Della tua rete non viene inviato nient'altro, oltre ai risultati dei suoi controlli e a ciò che dicono i suoi avvisi e i suoi errori.

Ogni richiesta nomina anche la sonda e la sua versione nell'intestazione `User-Agent`, per esempio `OneUptime-Probe/19.0.0`. Un firewall davanti a un OneUptime self-hosted può lasciar passare le sonde in base a quel nome: vedi [Far passare le sonde, gli agenti e la CLI attraverso un firewall](/docs/installation/docker-compose#far-passare-le-sonde-gli-agenti-e-la-cli-attraverso-un-firewall).

| Campo | Inviato | Cosa ne fa OneUptime |
| --- | --- | --- |
| `probeVersion` | Con ogni richiesta | Conserva la versione che la sonda esegue. La sua pagina e **Sonde personalizzate** indicano quando è più vecchia di OneUptime, e i suoi proprietari ricevono un avviso una volta quando resta indietro di una versione principale. |
| `probeCapabilities` | Con ogni richiesta | Affida alla sonda solo il lavoro che sa fare. Un controllo che richiede una sonda più recente fallisce, con una frase che dice di aggiornarla. |
| `probeInterfaceAddresses` | Una volta al minuto | Conserva gli indirizzi delle interfacce di rete della sonda, e quelli che le dà `PROBE_HOST_IP_ADDRESSES`. [Eventi di sicurezza](/docs/telemetry/security-events) riconosce da questi le interrogazioni, le scoperte e i controlli dei monitor della sonda nei tuoi flussi di rete, e la blocklist non li blocca mai. Gli indirizzi di loopback, link-local e multicast vengono esclusi. |
| `recentProblems` | Quando comunica, se c'è qualcosa di nuovo | Conserva per 24 ore, solo in Valkey, gli avvisi e gli errori registrati dalla sonda (al massimo gli ultimi 50), ogni volta che non ha potuto raggiungere OneUptime, e le impostazioni che ha stampato all'avvio, inviate una volta e poi ogni ora. Chiavi e password sono nascoste, come nel suo log. La sua pagina li mostra in **Problemi recenti** e **Impostazioni di avvio** ai Proprietari del progetto e agli Amministratori del progetto. Non viene inviato quando la sonda è stata avviata con `PROBE_SEND_RECENT_LOGS=false`. |

OneUptime conserva anche l'indirizzo da cui la sonda comunica, come lo vede: il NAT della tua rete, se ne ha uno. La pagina della sonda li mostra entrambi in **Stato della sonda**, come **Indirizzo di comunicazione** e **Indirizzi delle interfacce**, a chi può leggere la sonda, e nessuno dei due per una sonda che non ha ancora comunicato.

Ciò che una sonda dice dei propri indirizzi è la sua parola, e chiunque abbia la sua chiave potrebbe dichiarare qualsiasi indirizzo. Per questo Eventi di sicurezza non mette mai da parte traffico solo per il suo indirizzo: ogni host e ogni porta raggiunti devono anche essere tra quelli che la sonda deve raggiungere, e tutto ciò che va oltre viene segnalato, indicando la sonda.

## Connettersi tramite un proxy

Se la sonda deve passare da un proxy per raggiungere OneUptime o i siti che controlla, dalle l'indirizzo del proxy:

| Variabile | Cosa fa |
| --- | --- |
| `HTTPS_PROXY_URL` | Il proxy per gli indirizzi HTTPS, tra cui OneUptime stesso e la maggior parte dei siti. |
| `HTTP_PROXY_URL` | Il proxy per gli indirizzi HTTP semplici. |
| `NO_PROXY` | Host che la sonda raggiunge direttamente, separati da virgole. |

Scrivi l'indirizzo di un proxy come `http://proxy.example.com:8080`, oppure `http://username:password@proxy.example.com:8080` quando chiede nome utente e password. La maggior parte dei proxy serve entrambi i tipi di indirizzo, quindi imposta entrambe le variabili sullo stesso URL.

:::tabs
@tab Docker
```bash
docker run --name oneuptime-probe --network host --restart unless-stopped \
  -e PROBE_KEY=<probe-key> \
  -e PROBE_ID=<probe-id> \
  -e ONEUPTIME_URL=https://oneuptime.com \
  -e PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false \
  -e HTTP_PROXY_URL=http://proxy.example.com:8080 \
  -e HTTPS_PROXY_URL=http://proxy.example.com:8080 \
  -e NO_PROXY=localhost,.internal.example.com \
  -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```
@tab Docker Compose
```yaml title="docker-compose.yml"
services:
  oneuptime-probe:
    image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
    container_name: oneuptime-probe
    environment:
      - PROBE_KEY=<probe-key>
      - PROBE_ID=<probe-id>
      - ONEUPTIME_URL=https://oneuptime.com
      - PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false
      - HTTP_PROXY_URL=http://proxy.example.com:8080
      - HTTPS_PROXY_URL=http://proxy.example.com:8080
      - NO_PROXY=localhost,.internal.example.com
    network_mode: host
    restart: unless-stopped
```
@tab Kubernetes
```yaml title="oneuptime-probe.yaml"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: oneuptime-probe
spec:
  selector:
    matchLabels:
      app: oneuptime-probe
  template:
    metadata:
      labels:
        app: oneuptime-probe
    spec:
      enableServiceLinks: false
      containers:
        - name: oneuptime-probe
          image: oneuptime/probe:{{PROBE_IMAGE_TAG}}
          env:
            - name: PROBE_KEY
              valueFrom:
                secretKeyRef:
                  name: oneuptime-probe
                  key: PROBE_KEY
            - name: PROBE_ID
              value: "<probe-id>"
            - name: ONEUPTIME_URL
              value: "https://oneuptime.com"
            - name: HTTP_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: HTTPS_PROXY_URL
              value: "http://proxy.example.com:8080"
            - name: NO_PROXY
              value: "localhost,.internal.example.com"
            - name: PROBE_HOST_IP_ADDRESSES
              valueFrom:
                fieldRef:
                  fieldPath: status.hostIPs
          resources:
            requests:
              memory: 512Mi
            limits:
              memory: 2Gi
          livenessProbe:
            httpGet:
              path: /status/live
              port: 3874
            initialDelaySeconds: 30
            periodSeconds: 15
          readinessProbe:
            httpGet:
              path: /status/ready
              port: 3874
            periodSeconds: 10
```
:::

Cosa passa dal proxy:

- **Le richieste della sonda stessa a OneUptime.**
- **I controlli HTTP dei monitor**: monitor Website, API, Pagina di stato esterna, di certificato SSL, sintetici e di dominio. I monitor di certificato SSL e sintetici usano `HTTPS_PROXY_URL`, oppure `HTTP_PROXY_URL` quando è impostata solo quella. Le richieste dei monitor Custom Code partono direttamente, senza il proxy.
- **Non gli altri controlli.** Ping, Port, DNS, SNMP e gli altri controlli che non sono HTTP si connettono direttamente.

Una voce di `NO_PROXY` è un nome host (`api.internal`), un dominio con un punto iniziale o `*.` per ogni nome sotto di esso (`.internal.example.com`), uno dei due con una `:port`, un indirizzo (`10.0.0.5`, `fd00::5`), un intervallo di indirizzi (`10.0.0.0/8`, `fd00::/8`), oppure `*` per tutto. Un intervallo corrisponde a un monitor il cui URL contiene un indirizzo al suo interno, non a un nome host che si risolve al suo interno: elenca anche quei nomi. Ogni monitor legge l'elenco allo stesso modo, e la sonda registra all'avvio un avviso per ogni voce che non riesce a leggere, che ignora. Funzionano anche i nomi in minuscolo `http_proxy`, `https_proxy` e `no_proxy`, e `HTTP_PROXY` e `HTTPS_PROXY`.

## Monitorare destinazioni IPv6

Una sonda può monitorare una destinazione IPv6 solo se la sua rete ha IPv6:

- **Docker con `--network host`, o Compose con `network_mode: host`** (le configurazioni sopra): la sonda condivide la rete dell'host, quindi ha IPv6 esattamente quando ce l'ha l'host.
- **Una rete bridge di Docker** (quella che ottieni senza la rete dell'host): niente IPv6, a meno che IPv6 non sia attivato per quella rete (vedi sotto).
- **Kubernetes**: i pod hanno IPv6 solo su un cluster dual-stack o solo IPv6.

Per verificarlo, fai ping a un indirizzo IPv6 pubblico dall'interno della sonda:

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe ping -6 -c 1 2001:4860:4860::8888
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- ping -6 -c 1 2001:4860:4860::8888
```
:::

`1 received` significa che la sonda raggiunge le destinazioni IPv6. Se la sonda non ha IPv6 utilizzabile, `ping` fallisce subito e l'errore dice perché:

| Errore | Cosa significa |
| --- | --- |
| `Network is unreachable` | La rete della sonda non ha una route IPv6: una rete bridge di Docker senza IPv6, un cluster Kubernetes solo IPv4 o un host senza connettività IPv6. |
| `Cannot assign requested address` | IPv6 è disattivato nel namespace di rete della sonda. Controlla `net.ipv6.conf.all.disable_ipv6` e `net.ipv6.conf.lo.disable_ipv6`: in [un container che condivide la rete della sonda](#eseguire-test-dallinterno-della-sonda), `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` stampa `1` quando è disattivato. Con la rete dell'host sono le impostazioni dell'host. |
| `Address family not supported by protocol` | Il kernel è stato avviato con `ipv6.disable=1`, quindi la macchina non ha affatto IPv6. Rimuovilo dalla riga di comando del kernel e riavvia, oppure esegui la sonda su un'altra macchina. |

In ognuno di questi casi non è stato inviato nulla alla destinazione, quindi la sonda non può sapere se è attiva. Il controllo fallisce comunque, ma il motivo del fallimento di un monitor Ping indica la sonda invece di dire che la destinazione non ha risposto:

```text
This probe cannot send IPv6 traffic (ping6: connect: Cannot assign requested address), so 2001:db8::1 was never contacted. The probe has no usable IPv6 address or route; this says nothing about whether 2001:db8::1 is up. Monitor IPv6 destinations from a probe that has IPv6 connectivity.
```

Il percorso di rete registrato con il fallimento dice `Traceroute could not run: this probe cannot send IPv6 traffic (...)`. Correggi la rete della sonda o sposta il monitor su una sonda che ha IPv6.

### IPv6 senza la rete dell'host

Se non puoi usare la rete dell'host, collega la sonda a una rete Docker con IPv6 attivato. L'host stesso ha comunque bisogno di IPv6.

```bash
docker network create --ipv6 oneuptime-probe-ipv6
docker run --name oneuptime-probe --network oneuptime-probe-ipv6 --restart unless-stopped -e PROBE_KEY=<probe-key> -e PROBE_ID=<probe-id> -e ONEUPTIME_URL=https://oneuptime.com -d oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Docker Engine 27 e successivi scelgono una sottorete IPv6 per la rete e mascherano l'IPv6 in uscita della sonda dietro l'indirizzo dell'host. Le versioni precedenti richiedono una sottorete IPv6 esplicita (per esempio `docker network create --ipv6 --subnet fd00:0:0:1::/64 oneuptime-probe-ipv6`) e `"ip6tables": true` con `"experimental": true` in `/etc/docker/daemon.json`. Con Docker Compose, rimuovi `network_mode: host` e imposta `enable_ipv6: true` sulla rete della sonda.

## Ricerche dei nomi NetBIOS nelle scansioni di rilevamento

Una [scansione di rilevamento della rete](/docs/monitor/network-device-monitor) con **Cerca i nomi Windows (NetBIOS)** attivato invia dalla sonda query di nome NetBIOS (NBSTAT) a ogni host che non ha un nome di sistema SNMP. Per le scansioni che lo usano, consenti questo traffico:

- **Quali host vengono interrogati:** tutti gli host rilevati che non hanno un nome di sistema SNMP, e solo a indirizzi privati (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) o di NAT carrier-grade (`100.64.0.0/10`). Gli indirizzi pubblici non vengono mai interrogati. Prima vengono interrogati gli host che non hanno nemmeno un nome DNS inverso (PTR), poi quelli che ne hanno uno.
- **In uscita:** UDP da una porta di origine effimera (casuale, alta) della sonda verso la porta UDP 137 di quegli host. Le impostazioni del proxy qui sopra non si applicano.
- **In entrata:** le risposte, dalla porta UDP 137 di ciascun host verso quella porta effimera. Un firewall stateful le consente automaticamente. Senza di esse, gli host continuano a essere chiamati con il loro indirizzo IP.

La ricerca non richiede capability aggiuntive del container e funziona dalla rete dei pod di Kubernetes. Interroga al massimo 2.000 host per scansione (`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` porta il limite a 4.000), invia un'altra query a ogni host che non risponde, distribuisce le query a circa 100 al secondo e si ferma a un limite di tempo dimensionato su quel lavoro - circa 54 secondi per una ricerca completa di 2.000 host, e mai più di due minuti. Le sonde globali non inviano mai query NetBIOS, qualunque cosa dica la scansione, quindi esegui da una sonda personalizzata le scansioni che hanno bisogno dei nomi NetBIOS. L'opzione è attiva per le nuove scansioni. Le query NBSTAT verso molti host possono far scattare le regole di rilevamento delle intrusioni, quindi disattivala nelle scansioni delle reti dove conta, oppure avvisa prima il tuo team di sicurezza.

## Variabili d'ambiente

La sonda legge le sue impostazioni dal proprio ambiente all'avvio: modificane una, poi riavvia la sonda. Un numero che la sonda non riesce a leggere, o che esce dall'intervallo ammesso da una variabile, viene ignorato e si usa il valore predefinito; i limiti della cattura di pacchetti vengono invece riportati nel loro intervallo.

### Obbligatorie

| Variabile | Cos'è |
| --- | --- |
| `PROBE_KEY` | La chiave della sonda, da **Mostra ID e chiave**. Senza di essa la sonda si ferma all'avvio. |
| `PROBE_ID` | L'ID della sonda, da **Mostra ID e chiave**. Senza di esso la sonda si ferma all'avvio. |
| `ONEUPTIME_URL` | Dove si trova OneUptime: `https://oneuptime.com`, o l'URL della tua installazione. Senza di esso la sonda si ferma all'avvio. |

### Controllo dei monitor

| Variabile | Predefinito | Cosa fa |
| --- | --- | --- |
| `PROBE_MONITORING_WORKERS` | `10` | Quanti lotti di monitor la sonda controlla contemporaneamente. |
| `PROBE_MONITOR_FETCH_LIMIT` | `50` | Quanti monitor contiene un lotto. |
| `PROBE_MONITOR_RETRY_LIMIT` | `3` | Nuovi tentativi dopo il primo tentativo di un controllo fallito, usati quando un passaggio non imposta il proprio numero, quindi fino a 4 tentativi. `0` disattiva i nuovi tentativi. |
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Scadenza per controllare un monitor. Un controllo che a quel punto non è terminato è fallito, e il monitor viene controllato di nuovo al ciclo successivo. Il valore predefinito cresce quando si alza il timeout degli script sintetici, così uno script non viene mai interrotto. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Timeout degli script dei monitor sintetici, in millisecondi. |
| `PROBE_BROWSER_RUNNER_URL` | nessuno | Dove risponde il `browser-runner` della sonda, ad esempio `http://127.0.0.1:4100`. Senza, la sonda non esegue monitor sintetici. Vedi [Eseguire i monitor sintetici](#eseguire-i-monitor-sintetici). |
| `PROBE_BROWSER_RUNNER_KEY_FILE` | nessuno | Il file in cui il `browser-runner` scrive la sua chiave. La sonda invia la chiave con ogni controllo. |
| `PROBE_BROWSER_RUNNER_KEY` | nessuno | La chiave stessa, per una sonda e un `browser-runner` che non condividono una cartella: imposta la stessa su entrambi. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | Un'impostazione di `browser-runner`: impostala lì su `true` per eseguire Chromium, nei monitor sintetici, nella sua sandbox. Attivala solo quando il suo container gira con un profilo seccomp che consente la sandbox, come quello di Playwright: senza, Chromium non può avviarsi. Finché è disattivata, `browser-runner` scrive un avviso nel log all'avvio. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Numero massimo di esecuzioni di monitor sintetici in attesa di uno slot browser su questa sonda prima che smetta di prenderne in carico altre, minimo 1. Il valore predefinito è quattro volte la concorrenza sintetica della sonda (almeno 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Timeout degli script dei monitor Custom Code, in millisecondi. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Impostala su `true` per permettere ai monitor Website, API, Pagina di stato esterna e Custom Code di questa sonda di raggiungere indirizzi privati. Vedi [Accesso alla rete privata](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | I monitor Certificato SSL, Website e API di questa sonda chiedono all'emittente di un certificato se lo ha revocato, come fanno i browser. Impostala su `false` per smettere di chiedere, per esempio su una sonda senza accesso a Internet. Un emittente che la sonda non riesce a raggiungere non viene mai preso per una revoca: la sonda attende qualche secondo ogni responder che non riesce a raggiungere, circa una volta ogni 5 minuti. Vedi [Monitor certificato SSL](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Memoria, in megabyte, in cui questa sonda conserva gli elenchi di revoca dei certificati (CRL), minimo 1. Ogni CRL viene conservata fino al successivo aggiornamento del suo emittente, al massimo un'ora, e poi viene scaricata di nuovo solo se è cambiata. Se le CRL usate dai tuoi monitor non ci stanno, la sonda ne scarica alcune prima della scadenza e registra un avviso al massimo una volta all'ora. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Quanti dispositivi di rete la sonda interroga contemporaneamente. Aumentala per una sonda che interroga molti dispositivi. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Numero massimo di traceroute che la sonda esegue contemporaneamente dopo controlli di monitor di rete falliti, da 1 a 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Impostala su `false` per segnalare ogni controllo fallito di un indirizzo pubblico mentre la sonda ha perso l'accesso a internet che aveva, invece di trattenerne il risultato finché la sonda non torna. Vedi [Quando una sonda perde l'accesso a internet](#quando-una-sonda-perde-laccesso-a-internet). |
| `PROBE_INTERNET_ACCESS_CHECK_ENABLED` | `true` | Impostala su `false` in una rete senza accesso a internet: la sonda non chiede più a nessun sito su internet se è online, e segnala ogni controllo fallito così com'è. Vedi [Quando una sonda perde l'accesso a internet](#quando-una-sonda-perde-laccesso-a-internet). |

I limiti entro cui gira un monitor sintetico (quanti contemporaneamente, la loro memoria e il loro disco) sono nella pagina [Monitor sintetico](/docs/monitor/synthetic-monitor).

### Comunicazione con OneUptime

| Variabile | Predefinito | Cosa fa |
| --- | --- | --- |
| `HTTP_PROXY_URL`, `HTTPS_PROXY_URL`, `NO_PROXY` | nessuno | Le impostazioni del proxy: vedi [Connettersi tramite un proxy](#connettersi-tramite-un-proxy). |
| `PROBE_API_REQUEST_TIMEOUT_IN_MS` | `45000` | Scadenza di ogni richiesta che la sonda invia a OneUptime. |
| `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` | `10000` | Registrare un avviso per le richieste a OneUptime più lente di così. |
| `PROBE_HOST_IP_ADDRESSES` | nessuno | Gli indirizzi IP dell'host, separati da virgole, per una sonda senza la rete dell'host: elencati accanto a quelli della sonda ogni volta che comunica. Vedi [Avviare la sonda](#avviare-la-sonda). |
| `PROBE_INGEST_BATCH_SIZE` | `50` | Numero massimo di risultati di controllo che la sonda raggruppa in una richiesta batch verso OneUptime, da 1 a 200. |
| `PROBE_INGEST_FLUSH_INTERVAL_MS` | `300` | Attesa massima in millisecondi prima che la sonda invii un batch parziale di risultati, da 0 a 10000. |
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Numero massimo di risultati non inviati tenuti in memoria sulla sonda mentre OneUptime è occupato o non raggiungibile, da 1 a 50000. Insieme occupano al massimo 256 MB. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Numero massimo di risultati di polling di dispositivi di rete che la sonda raggruppa in una richiesta batch verso OneUptime, da 1 a 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Attesa massima in millisecondi prima che la sonda invii un batch parziale di risultati di dispositivi di rete, da 0 a 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Numero massimo di risultati di dispositivi di rete non inviati tenuti in memoria sulla sonda mentre OneUptime è occupato, da 1 a 20000. Insieme occupano al massimo 256 MB. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Impostala su `false` per non inviare, quando la sonda comunica, nessuno degli avvisi e degli errori che registra, delle volte in cui non ha potuto raggiungere OneUptime o delle sue impostazioni di avvio: restano nel suo log. Vedi [Cosa invia una sonda quando comunica](#cosa-invia-una-sonda-quando-comunica). |

Per le sonde che esegue un OneUptime self-hosted, `PROBE_SEND_RECENT_LOGS` è `GLOBAL_PROBE_1_SEND_RECENT_LOGS` in `config.env` con Docker Compose (`GLOBAL_PROBE_2_SEND_RECENT_LOGS` per la sonda il cui nome è in `GLOBAL_PROBE_2_NAME`), o `probes.<name>.sendRecentLogs` nei valori del chart Helm.

### Rilevamento della rete

| Variabile | Predefinito | Cosa fa |
| --- | --- | --- |
| `PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS` | `5400000` (90 minuti) | Scadenza di un passaggio di rilevamento della rete, dopo la quale viene abbandonato e la scansione risulta fallita. |
| `PROBE_DISCOVERY_PROGRESS_INTERVAL_IN_MS` | `30000` | Ogni quanto un passaggio di rilevamento in corso carica gli host trovati fin lì, così una scansione lunga mostra i progressi e i suoi dispositivi possono essere importati prima che finisca. Minimo `5000`. |
| `PROBE_DISCOVERY_SCAN_CONCURRENCY` | `0` | Numero fisso di indirizzi che un passaggio di rilevamento sonda contemporaneamente. Lasciala non impostata (o a `0`) per dimensionarlo in base alla destinazione della scansione, che è ciò che vuoi a meno che il container della sonda non sia insolitamente piccolo o insolitamente grande. |
| `PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS` | `0` | Limite di tempo, in millisecondi, per cercare i nomi DNS inversi (PTR) degli host trovati da un passaggio. Vedi sotto. |
| `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS` | `0` | Quanti host può interrogare la ricerca NetBIOS di una scansione. Vedi sotto. |
| `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS` | `4` | Numero massimo di scansioni di rilevamento indipendenti in esecuzione contemporaneamente su questa sonda, da 1 a 16. Vedi sotto. |

`PROBE_DISCOVERY_REVERSE_DNS_BUDGET_IN_MS`: lasciala non impostata (o a `0`) per dimensionare il limite in base al numero di host: 60 secondi fino a circa 860 host, crescendo fino a un massimo di 10 minuti. Puoi impostarla da 1000 a 1200000. Gli host che le ricerche non raggiungono in tempo non ottengono un nome DNS inverso (vengono elencati per indirizzo IP, a meno che SNMP o NetBIOS non li nomini), e il messaggio di stato della scansione dice quanti ne sono stati persi. Una ricerca che scade o fallisce viene ripetuta una volta finché dura il limite, interrogando a turno ciascuno dei server dei nomi della sonda. Alzala per una rete grande dietro un server DNS lento.

`PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`: per le scansioni con i nomi NetBIOS attivati, la ricerca interroga ogni host senza nome di sistema SNMP, prima quelli senza nome DNS inverso. Lasciala non impostata (o a `0`) per mantenere il tetto integrato di 2.000; puoi impostarla da 1 a 4000. Gli host oltre il tetto non vengono interrogati, e il messaggio di stato della scansione dice quanti. Alzarla allunga anche la ricerca (il suo limite di tempo ne dipende: circa 104 secondi con 4.000 host) e mette in rete più datagrammi NBSTAT, che le regole di rilevamento delle intrusioni tengono d'occhio.

`PROBE_DISCOVERY_MAX_CONCURRENT_SCANS`: la sonda cerca un'altra scansione in attesa ogni minuto finché ha capacità, così una scansione lunga non blocca tutte le altre. Quando tutti gli slot sono occupati, le scansioni in più restano in attesa finché uno slot non si libera. Ogni scansione ha la propria concorrenza di host, quindi l'uso delle risorse cresce con entrambe le impostazioni; abbassa uno dei due limiti per i container piccoli. Impostala su 1 per eseguire le scansioni una dopo l'altra.

Aggiorna il server OneUptime prima di aggiornare le sonde personalizzate per usare il rilevamento in parallelo. Il server deve poter escludere le scansioni che la sonda sta ancora eseguendo, così la modifica di una scansione in corso mette in coda in sicurezza la sua nuova configurazione. Quando colleghi una sonda aggiornata a un server più vecchio, imposta `PROBE_DISCOVERY_MAX_CONCURRENT_SCANS=1` finché il server non viene aggiornato.

### Cattura di pacchetti

| Variabile | Predefinito | Cosa fa |
| --- | --- | --- |
| `PROBE_PACKET_CAPTURE_ENABLED` | disattivata | Impostala su `true` per permettere a chi ha il permesso di avviare catture di pacchetti su questa sonda dalla dashboard. Le catture richiedono anche la rete dell'host e la capability `NET_RAW`. Vedi [Cattura di pacchetti](/docs/probe/packet-capture). |
| `PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS` | `1800` | La cattura di pacchetti più lunga che questa sonda esegue, da 5 a 1800. |
| `PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB` | `25` | Il file di cattura più grande che questa sonda crea, da 1 a 25. |

### Su cosa è in ascolto la sonda

Una sonda apre solo connessioni in uscita, a meno che tu non attivi un listener, o ne mantenga uno attivo per impostazione predefinita:

| Listener | Impostazione | Predefinito | Per saperne di più |
| --- | --- | --- | --- |
| Richieste in arrivo e heartbeat | `PROBE_INGRESS_PORT` | Disattivato | [Ingress richieste in arrivo](/docs/probe/incoming-request-ingress) |
| Trap SNMP | `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Attivo, UDP 162 | [Monitor dispositivi di rete](/docs/monitor/network-device-monitor) |
| Syslog | `PROBE_SYSLOG_RECEIVER_ENABLED` | Attivo, UDP e TCP 5140 | [Eventi di rete](/docs/monitor/network-events) |
| NetFlow, IPFIX e sFlow | `PROBE_NETFLOW_RECEIVER_ENABLED` | Attivo, UDP 2055, 4739 e 6343 | [Traffico di rete](/docs/monitor/network-traffic) |
| Controlli di salute | `PORT` | Attivo, TCP 3874 | `/status/live` e `/status/ready` |

In un container, una porta è raggiungibile da altre macchine solo con la rete dell'host o se la pubblichi.

Il ricevitore syslog inoltra al massimo `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` messaggi al minuto, `600` per impostazione predefinita. Oltre questo limite continua a inoltrare i messaggi di un dispositivo che ne ha inviato meno di un decimo, fino ad altrettanti, e quelli che legge come eventi di rete, fino ad altrettanti. Scarta il resto e scrive nel log quanti ne ha scartati, e quale indirizzo ne ha inviati di più.

Finché OneUptime non è raggiungibile, anche quando la sonda si avvia prima di OneUptime, la sonda conserva i trap SNMP, i messaggi syslog e i record di flusso che arrivano, e li invia appena OneUptime risponde, i più vecchi per primi. Conserva fino a 2.000 trap, 5.000 messaggi e 15.000 record di flusso, meno se sono grandi; oltre questo limite scarta i più vecchi e scrive nel log quanti. Sono solo nella memoria della sonda, quindi vanno persi quando la sonda si riavvia.

La sonda conserva anche ciò che i suoi controlli rilevano nel frattempo, e lo invia con l'ora di ciascun controllo. Un risultato attende finché non è il momento del controllo successivo del suo monitor, al massimo un giorno, e viene tralasciato se ne segue uno più recente. Attendono al massimo `PROBE_INGEST_MAX_QUEUE_SIZE` risultati, anch'essi solo nella memoria della sonda.

`PROBE_NAME` e `PROBE_DESCRIPTION` vengono letti solo dalle sonde che si registrano da sole con `REGISTER_PROBE_KEY`, come le sonde che un'installazione self-hosted esegue per tutti i progetti. Una sonda di questo tipo imposta di nuovo nome e descrizione a ogni avvio, quindi si modificano in queste variabili e non nell'Admin Dashboard. Una sonda personalizzata prende nome e descrizione dalla dashboard.

## Risoluzione dei problemi

### Diagnosticare una sonda disconnessa

Una sonda viene segnalata come `Disconnected` quando le sue richieste a OneUptime smettono di andare a buon fine. Il log della sonda dice dove si è bloccata ogni richiesta fallita, quindi raramente devi tirare a indovinare.

Quando la sonda raggiunge di nuovo OneUptime, puoi leggere le stesse informazioni nella sua pagina, senza una shell sul suo host. **Problemi recenti** dice da quando a quando non ha potuto raggiungere OneUptime, quante richieste sono fallite, dove si sono bloccate e come è andato il suo autotest di connettività, ed elenca gli avvisi e gli errori che ha registrato. **Impostazioni di avvio** mostra il blocco dell'ambiente che ha stampato all'avvio. Entrambi sono mostrati ai Proprietari del progetto e agli Amministratori del progetto, per 24 ore; quelli di una sonda globale sono in **Integrità di OneUptime > Sonde globali** nell'Admin Dashboard. Finché la sonda non può raggiungere OneUptime non può inviare nulla, quindi leggi il suo log.

:::steps
#### Leggere il blocco dell'ambiente stampato all'avvio

Ogni sonda stampa le sue impostazioni all'avvio, in una riga che inizia con `Settings of this probe`: l'URL di OneUptime che usa, la scadenza delle sue richieste, le sue impostazioni del proxy, i resolver DNS che ha ereditato, la sua versione e il sistema operativo su cui gira. La sua pagina le mostra in **Impostazioni di avvio**. Includile ogni volta che segnali un problema.

#### Trovare il rapporto di errore

Ogni richiesta fallita a OneUptime registra una riga con `stalledAt` e ciò che significa. `stalledAt` è la fase che la richiesta non ha mai superato:

| `stalledAt` | Cosa significa |
| --- | --- |
| `SocketAssignment` | Niente è uscito dalla macchina. Il pool di socket era saturo, oppure un proxy configurato non ha mai completato il suo tunnel CONNECT. |
| `TcpConnect` | La macchina ha inviato SYN e non ha ricevuto nulla: un firewall o un dispositivo di sicurezza scarta i pacchetti, oppure l'host non è raggiungibile. |
| `TlsHandshake` | TCP si è connesso, TLS non si è mai concluso. Di solito un dispositivo intermedio che ispeziona il TLS. |
| `RequestSend` | Connesso, ma la richiesta non è mai stata scritta per intero: l'altra parte ha smesso di leggere. |
| `WaitingForServerResponse` | La richiesta è stata consegnata e il server non ha restituito nulla. **La rete della sonda va bene**: controlla il server OneUptime, il suo bilanciatore di carico e il suo reverse proxy. |
| `ResponseBody` | Il server ha iniziato a rispondere e si è bloccato a metà. |
| `Unknown` | La sonda non è riuscita a capire dove si è fermata la richiesta. Leggi poi l'autotest di connettività, più sotto. |

#### Leggere l'autotest di connettività

Dopo tre errori consecutivi la sonda testa lo stesso server uno strato alla volta (DNS, poi TCP, poi TLS, poi un vero scambio HTTP) e registra ogni fase con i suoi tempi. La prima fase che fallisce è la tua risposta. Quando è configurato un proxy, la sonda testa il tratto fino al proxy, perché è l'unico tratto che fa davvero. Il test viene eseguito al massimo una volta ogni cinque minuti.

#### Tenere d'occhio le richieste lente prima che falliscano

Le richieste che vanno a buon fine ma durano più di `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` vengono registrate con la loro durata. Una sonda che inizia a registrare richieste da 20 secondi si sta avvicinando alla scadenza di 45 secondi.
:::

Sul lato server di OneUptime, anche una richiesta della sonda a cui si risponde lentamente, o che la sonda ha abbandonato prima che fosse inviata una risposta, viene registrata, con l'id della sonda. Quei due log insieme dicono da quale lato della connessione sta il problema.

### Una sonda è in ritardo

Una sonda è **In ritardo** quando i suoi monitor attendono più di un minuto oltre l'orario di controllo, quindi vengono controllati meno spesso di quanto impostato. Il suo **Stato** nella tabella **Sonde personalizzate** indica allora di quanto è in ritardo, per esempio 15 minuti: quanto ha atteso oltre l'orario di controllo il suo monitor che attende da più tempo. La sua pagina indica lo stesso, e da quando, in **Controlli dei monitor**. Per le sonde che un OneUptime self-hosted esegue da sé, lo segnala anche Integrità di OneUptime nel Pannello amministratore, con di quanto e da quando. Lo stesso vale per i dispositivi di rete che interroga: quando attendono più di un minuto oltre l'orario di interrogazione, anche il suo **Stato** mostra **In ritardo**, e la sua pagina mostra **Interrogazioni dei dispositivi di rete** con di quanto e da quando. Un dispositivo che attende il suo turno mantiene allora lo stato dei suoi monitor invece di andare offline, e i proprietari della sonda vengono avvisati una volta: vedi [Monitor dispositivi di rete](/docs/monitor/network-device-monitor#un-dispositivo-alla-volta). Gli amministratori principali vengono avvisati quando una sonda globale resta indietro, e un [monitor dello stato delle sonde](/docs/monitor/probe-status-monitor) può generare un avviso quando una delle tue resta indietro.

Una sonda può restare indietro anche perché OneUptime non le sta affidando il suo lavoro: le repliche App di OneUptime respingono la maggior parte delle richieste di lavoro delle sonde per mancanza di capacità, e tutte le sonde restano indietro insieme. La sua pagina lo dice allora, e da quando, al posto di che cosa cambiare sulla sonda. Sulla sonda non c'è niente da cambiare, e recupererà il ritardo appena OneUptime tornerà a distribuire il lavoro. In un OneUptime self-hosted, Integrità di OneUptime nel Pannello amministratore nomina quelle repliche App e dice che cosa fare, a cominciare dal riavviarle. Gli amministratori principali vengono avvisati dalle loro [Notifiche di interruzione](/docs/emails/email-providers#essere-avvisati-quando-lemail-o-le-sonde-si-fermano), e ognuna di quelle repliche scrive una riga `Probe alarm:` nel suo log.

Una sonda controlla fino a `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitor alla volta, 500 con le impostazioni predefinite, e ne chiede altri appena ha spazio. Chiede i suoi monitor nello stesso momento di ogni minuto, e quando smaltire ciò che è previsto si spinge nel minuto successivo, da lì in poi li chiede prima nel minuto, così i suoi monitor continuano a essere controllati ogni minuto. Resta indietro quando sono previsti più monitor di quanti ne possa controllare, per esempio quando molti dei loro controlli durano fino al timeout. Per farla rimettere in pari:

- Aggiorna la sonda. Una sonda più vecchia chiede i suoi monitor solo una volta al minuto, quindi controlla al massimo `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitor al minuto.
- Lasciale controllare più monitor alla volta: aumenta `PROBE_MONITORING_WORKERS`, poi riavvia la sonda. Per le sonde che esegue un OneUptime self-hosted, è `GLOBAL_PROBE_1_MONITORING_WORKERS` in `config.env` con Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` per la sonda il cui nome è in `GLOBAL_PROBE_2_NAME`), o il `monitoringWorkers` della sonda nei valori del chart Helm.
- Dalle più CPU e memoria, oppure esegui un'altra copia con lo stesso `PROBE_ID` e lo stesso `PROBE_KEY`: le copie si dividono i suoi monitor.

Una sonda interroga fino a `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` dispositivi di rete alla volta, 25 con le impostazioni predefinite, e ne chiede altri appena ha spazio. Resta indietro con loro quando sono previsti più dispositivi di quanti ne possa interrogare, per esempio quando molti non rispondono e le loro interrogazioni durano fino al timeout. Per farla rimettere in pari:

- Aggiorna la sonda. Una sonda più vecchia chiede i suoi dispositivi solo una volta al minuto, quindi ne interroga al massimo `NETWORK_DEVICE_POLL_FETCH_LIMIT` al minuto, 250 per impostazione predefinita.
- Lasciale interrogare più dispositivi alla volta: aumenta `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, poi riavvia la sonda. Per le sonde che esegue un OneUptime self-hosted, è `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` in `config.env` con Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` per la sonda il cui nome è in `GLOBAL_PROBE_2_NAME`), o `networkDevicePollConcurrency` della sonda nei valori del chart Helm.
- Dalle più CPU e memoria, oppure esegui un'altra copia con lo stesso `PROBE_ID` e lo stesso `PROBE_KEY`: le copie si dividono i suoi dispositivi.
- Sposta alcuni dei suoi dispositivi su un'altra sonda.

Finché resta indietro con i suoi dispositivi, la sua pagina dice quanti ne interroga al minuto, quanti dovrebbe interrogarne per interrogare ciascuno con la frequenza impostata, e a quale valore impostare `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, e su quante copie, per stare al passo. L'avviso che ricevono i suoi proprietari dice lo stesso. Per le sonde che un OneUptime self-hosted esegue da sé, Integrità di OneUptime nel Pannello amministratore dice cosa impostare.

### Quando una sonda perde l'accesso a internet

Una sonda che raggiunge internet controlla di raggiungerlo ancora all'avvio e ogni dieci minuti: interroga google.com, facebook.com, microsoft.com, youtube.com e apple.com via HTTPS, tramite le sue impostazioni del proxy. Quando ne raggiungeva uno e ora non ne raggiunge nessuno, ha perso la sua via d'uscita (una modifica al firewall o al proxy, un resolver DNS che non funziona sul suo host, un'interruzione del gateway NAT), e ogni controllo di un indirizzo pubblico fallisce per questo. La sonda allora:

- registra una riga che lo dice, e segnala quando e perché ogni volta che comunica: Integrità di OneUptime nell'Admin Dashboard la nomina, e la pagina di una sonda personalizzata lo dice in **Accesso a internet**;
- trattiene i risultati dei suoi controlli falliti di indirizzi pubblici finché non raggiunge di nuovo i siti, come fanno le sonde di OneUptime Cloud, così i loro monitor mantengono il loro stato invece di andare tutti giù insieme. Un controllo fallito interroga di nuovo i siti, quindi la sonda trattiene fin dal primo. I controlli di indirizzi privati (RFC 1918, CGNAT e indirizzi IPv6 unique-local, nomi a etichetta singola, nomi che terminano in `.local` o `.internal`, e nomi che si risolvono in tali indirizzi) vengono comunque segnalati, e così ogni prova con Testa il monitor. Anche i controlli falliti di un monitor sintetico o Custom Code vengono trattenuti, quando tutti gli indirizzi scritti nel suo script sono pubblici.

Imposta `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` per segnalare ogni controllo fallito così com'è. Una sonda che non ha raggiunto nessuno di questi siti dal suo avvio, come una in una rete isolata, non trattiene mai un risultato: segnala ogni controllo come ha sempre fatto.

In una rete tenuta fuori da internet, imposta `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`, così il tuo firewall non vede tentativi di raggiungere questi siti. La sonda non ne interroga più nessuno: né all'avvio, né ogni dieci minuti, né dopo un controllo fallito. Non prova nemmeno i server di posta di Google, Microsoft e Apple, come fa una sonda che non può inviare ping quando un server di posta su internet non risponde sulla porta 25. Segnala ogni controllo fallito così com'è, e la pagina di una sonda personalizzata dice **Controllo disattivato** in **Accesso a internet**.

Per le sonde che esegue un OneUptime self-hosted, imposta `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` in `config.env` con Docker Compose (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` per la sonda il cui nome è in `GLOBAL_PROBE_2_NAME`) ed esegui `npm start`, oppure imposta `probes.<name>.holdResultsWhenOffline: false` nei valori del chart Helm ed esegui `helm upgrade`. `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` e `probes.<name>.internetAccessCheckEnabled: false` disattivano il controllo nello stesso modo.

Quando più di una sonda controlla gli stessi monitor, OneUptime nomina anche una sonda che fallisce ciò che le altre superano: più dell'80% dei suoi controlli di almeno 10 monitor che un'altra sonda ha visto attivi negli ultimi 10 minuti. Lo dice Integrità di OneUptime, e la pagina di una sonda personalizzata in **Altre sonde**.

### Eseguire test dall'interno della sonda

Una sonda può raggiungere indirizzi diversi e trovare nomi diversi rispetto al tuo computer. Questi comandi, eseguiti nel suo container, mostrano che cosa vede la sonda:

| Comando | Che cosa mostra |
| --- | --- |
| `ping -c 3 <address>` | Se un indirizzo risponde a un ping. |
| `traceroute <address>` | Il percorso fino a un indirizzo. |
| `oneuptime lookup <name>` | Gli indirizzi di un nome, così come li trovano i controlli della sonda. |
| `oneuptime lookup <address>` | Il nome di un indirizzo, secondo ciascun server DNS della sonda. Le scansioni di rete danno agli host questo nome. |
| `oneuptime in-container fetch <URL>` | Lo stato HTTP con cui risponde un URL, o perché non risponde. |
| `oneuptime in-container date` | L'orologio della sonda. |

:::tabs
@tab Docker
```bash
docker exec oneuptime-probe oneuptime lookup fileserver.example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/oneuptime-probe -- oneuptime lookup fileserver.example.com
```
:::

Le sonde precedenti alla 19.1 hanno `nslookup` al posto di `oneuptime lookup`.

L'immagine della sonda non ha una shell né altri strumenti. Per usare i tuoi, avvia un container che condivide la rete della sonda:

:::tabs
@tab Docker
```bash
docker run --rm -it --network container:oneuptime-probe alpine sh
```
@tab Kubernetes
```bash
kubectl debug -it <probe-pod> --image=alpine -- sh
```
:::

### Altri problemi

:::details La sonda si ferma subito dopo l'avvio
Il suo log indica cosa manca: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set` o `PROBE_ID is not set`. Quando sono impostati tutti e tre ma l'ID e la chiave non corrispondono a una sonda, OneUptime li rifiuta e la sonda si ferma subito, con la risposta di OneUptime nel suo log: `No probe has this ID and key`. Copia di nuovo l'ID e la chiave con **Mostra ID e chiave**.

Quando l'ID è quello di una sonda e la chiave non è la sua, lo dice anche la pagina della sonda, sotto il suo stato di connessione: quando la sonda è stata rifiutata l'ultima volta, e da quale indirizzo, per 24 ore.
:::

:::details La sonda si è avviata mentre OneUptime non era raggiungibile
Continua a riprovare, e si connette appena OneUptime risponde: 30 secondi dopo il primo errore, poi circa una volta al minuto. Ogni errore viene registrato con cosa è andato storto e quando la sonda riproverà, in una riga che inizia con `Failed to register probe`. Finché non si connette, `/status/ready` risponde che non è ancora registrata.
:::

:::details La sonda resta disconnessa dopo il riavvio del suo host
È stata avviata senza una policy di riavvio, quindi è rimasta ferma. Avviala con `docker start oneuptime-probe`, poi assegnale la policy con `docker update --restart unless-stopped oneuptime-probe`, così che si avvii da sola dopo il prossimo riavvio.
:::

:::details La sonda funzionava finché qualcuno non ne ha reimpostato la chiave
**Reimposta la chiave della sonda**, nella pagina della sonda, crea una nuova chiave e quella vecchia smette subito di funzionare. Copia la nuova chiave con **Mostra ID e chiave**, impostala come `PROBE_KEY` e riavvia la sonda.

Fino ad allora, la pagina della sonda lo dice sotto il suo stato di connessione: quando la sonda è stata rifiutata l'ultima volta, da quale indirizzo, e che la chiave che invia è quella che aveva prima della reimpostazione.
:::

:::details Una sonda globale self-hosted compare due volte, e quella vecchia resta disconnessa
Una sonda globale è riconosciuta solo dalla sua chiave. Avviata con una nuova chiave, si registra come nuova sonda globale con lo stesso nome, e ogni monitor resta su quella vecchia, che resta nello stato **Disconnesso**. Succede quando la chiave viene generata di nuovo, per esempio dal chart Helm con Argo CD o con `helm template` senza `gitops: argocd`. Il log del server allora nomina la nuova sonda e dice cosa fare. OneUptime non sposta mai i monitor da solo: chiunque abbia `REGISTER_PROBE_KEY` può registrare una sonda con qualsiasi nome, quindi un nome non prova nulla. Ai nuovi monitor non viene più assegnata una sonda globale che è nello stato **Disconnesso** da più di un giorno.

Per far controllare di nuovo i monitor, fai una di queste cose nell'Admin Dashboard, in **Impostazioni > Sonde globali**:

- Restituisci alla sonda la sua vecchia chiave. Scegli **Mostra ID e chiave** sulla riga vecchia, imposta quella chiave come `PROBE_KEY` della sonda (la `key` della sonda nei valori del chart Helm, o `GLOBAL_PROBE_1_KEY` in `config.env`), riavvia la sonda, poi elimina la riga nuova.
- Oppure scegli **Sposta i monitor** sulla riga vecchia e scegli la nuova sonda. Ogni monitor della vecchia sonda, in ogni progetto, passa a quella nuova in un solo passaggio. Un monitor che viene già eseguito su entrambe le mantiene entrambe. Poi elimina la riga vecchia.

Fissa la chiave perché non cambi di nuovo: con il chart Helm, imposta la `key` o l'`existingSecret` della sonda, oppure `gitops: argocd` (vedi [Argo CD e `helm template`](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template) nella documentazione del chart).
:::

:::details Un monitor dice di non poter raggiungere un indirizzo privato
Le sonde rifiutano gli indirizzi privati finché non li consenti. Imposta `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` sulla sonda e riavviala: vedi [Accesso alla rete privata](/docs/self-hosted/private-network-access).
:::

Se hai ancora problemi, apri una issue su [GitHub](https://github.com/oneuptime/oneuptime) o [contatta il supporto](https://oneuptime.com/support).

## Prossimi passi

:::cards
- [Creare un monitor](/docs/monitor/create-monitor): Scegliere cosa controllare e quali sonde lo controllano.
- [Ingress richieste in arrivo](/docs/probe/incoming-request-ingress): Far inviare heartbeat tramite la sonda ai servizi senza accesso a Internet.
- [Cattura di pacchetti](/docs/probe/packet-capture): Catturare dalla dashboard il traffico che vede la sonda.
- [Accesso alla rete privata](/docs/self-hosted/private-network-access): Far controllare indirizzi privati a una sonda.
:::
