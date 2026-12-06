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
- **Una macchina nella rete da monitorare.** Le servono Docker, Docker Compose o Kubernetes, un percorso verso i servizi che la sonda controllerà e HTTPS in uscita verso `ONEUPTIME_URL`. Outbound HTTPS to the internet is optional: see [When a probe loses its internet access](#when-a-probe-loses-its-internet-access).

## Installare una sonda

:::steps
### Creare la sonda

Apri **Monitor → Impostazioni → Sonde** e fai clic su **Crea: Sonda**. Dalle un **Nome** e una **Descrizione**: sono obbligatori entrambi. **Altri campi** contiene il **Logo della sonda**, **Aggiungi ai nuovi monitor**, che fa partire ogni nuovo monitor con questa sonda selezionata, e le **Etichette**.

On a self-hosted OneUptime, a master admin can create a global probe instead, which every project can use, in the Admin Dashboard under **Settings > Global Probes**. There, **Add to new monitors**, under **More fields**, starts on: new monitors start with the probe selected, except in a project that turned off **Add global probes to new monitors** on this page. To put the probe on the monitors there are already, pick **Add to Existing Monitors** in its menu, which says how many monitors that is before it adds the probe. It adds it to every monitor a probe checks, but not in those projects, and not to a monitor made for a network device, which keeps its device's probe. A monitor someone took the probe off gets it back.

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
Put the probe's key in a Secret first, so that the Deployment does not hold it:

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

Each setup starts the probe again after it crashes and after its host restarts: Docker and Docker Compose with the `unless-stopped` restart policy, which the install script sets too, and Kubernetes with its Deployment. A probe started with an older command, without `--restart`, stays stopped after a reboot: give it the policy with `docker update --restart unless-stopped oneuptime-probe`.

Each setup starts the probe from the image of the release this OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, as the install script and the command on the probe's page do, so the probe runs every check OneUptime hands it. These docs name the release of the OneUptime that serves them: on a self-hosted OneUptime, open them there, or copy the command from the probe's page.

Senza la rete dell'host, come nel Deployment Kubernetes qui sopra o con Docker su una rete bridge, i controlli della sonda lasciano la macchina dall'indirizzo proprio dell'host, che la sonda non vede dal suo container. `PROBE_HOST_IP_ADDRESSES` le indica quell'indirizzo, così che [Eventi di sicurezza](/docs/telemetry/security-events) riconosca le interrogazioni, le scoperte e i controlli dei monitor della sonda come lavoro suo. Il Deployment Kubernetes lo imposta da `status.hostIPs`, che contiene i due indirizzi di un nodo dual-stack; su Kubernetes precedenti alla 1.29, usa `status.hostIP`. Su una rete bridge Docker, indica tu l'indirizzo dell'host, per esempio `-e PROBE_HOST_IP_ADDRESSES=192.168.1.20`.

The Kubernetes Deployment also sets `enableServiceLinks: false`. Otherwise Kubernetes gives the probe a variable for every Service in its namespace, and one called `redis`, `database` or `clickhouse` gives it a value such as `REDIS_PORT=tcp://10.96.12.7:6379` under the name of a OneUptime setting: the probe ignores it and says so in its log. With its 2Gi memory limit, the probe runs one synthetic check at a time: [Synthetic Monitor](/docs/monitor/synthetic-monitor) says what more checks at once need. Kubernetes restarts the probe when `/status/live` stops answering, and counts it ready once `/status/ready` says it has connected to OneUptime.

### Verificare che si connetta

Entro un paio di minuti, lo **Stato** della sonda nella tabella **Sonde personalizzate** indica **Connesso**. Se indica ancora **Disconnesso**, il log della sonda dice perché: vedi [Diagnosticare una sonda disconnessa](#diagnosticare-una-sonda-disconnessa).

### Far controllare un monitor dalla sonda

Una sonda controlla solo i monitor a cui è aggiunta. Un nuovo monitor sceglie le sue sonde nel passaggio **Sonde e intervallo** di **Crea monitor**. Per un monitor esistente, aprilo e vai su **Configurazione → Sonde e intervallo**. La pagina ha tre schede:

- **Intervallo di monitoraggio**: ogni quanto ciascuna sonda del monitor lo controlla. Scegli un intervallo e viene salvato subito. I monitor sintetici, Custom Code e di certificato SSL sono offerti ogni 5 minuti o più; uno che ha già un intervallo più breve, o una pianificazione impostata tramite l'API, la mantiene e la mostra nell'elenco.
- **Sonde**: fai clic su **Aggiungi sonda** e scegli la tua sonda personalizzata. Perché una sonda smetta di controllare questo monitor, disattivala con **Modifica** nel menu della riga, oppure elimina la riga.
- **Accordo tra sonde**: quante sonde del monitor devono vedere lo stesso risultato prima che il suo stato cambi, inserito nella frase «Cambia lo stato di questo monitor quando ... sonde concordano». Lascia la casella vuota per tutte. Partecipano solo le sonde attive e connesse, quindi anche un numero più alto significa tutte. Il numero viene salvato quando lasci la casella o premi **Enter**.

I monitor che le sonde non controllano (Manuale, Richiesta in arrivo, Email in arrivo, Server, Dispositivo di rete e i monitor di telemetria) non hanno la pagina Sonde e intervallo.
:::

> [!TIP]
> Una sonda che deve controllare indirizzi privati, come `http://10.0.0.5/health`, ha bisogno di `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`. Le sonde rifiutano gli indirizzi privati finché non li consenti: vedi [Accesso alla rete privata](/docs/self-hosted/private-network-access). Se non ti serve la raccolta passiva di Syslog o flussi sulle porte dell'host, imposta `PROBE_SYSLOG_RECEIVER_ENABLED=false` e `PROBE_NETFLOW_RECEIVER_ENABLED=false` (oppure usa lo script `/install/probe` del tuo server, che li disattiva per impostazione predefinita).

## Aggiornare una sonda

A probe runs the release of the image it was started from. To update it, start it again with the same probe ID and key from the image of the release OneUptime runs, `oneuptime/probe:{{PROBE_IMAGE_TAG}}`. The `oneuptime/probe:release` image is always the newest release, which can be newer than a self-hosted OneUptime.

A probe of a server that follows the stable channel can run `oneuptime/probe:stable`, the newest stable release, instead: see [Release channels](/docs/installation/upgrading#release-channels).

:::tabs
@tab Docker
```bash
docker pull oneuptime/probe:{{PROBE_IMAGE_TAG}}
docker rm -f oneuptime-probe
```

Poi esegui di nuovo il comando di [Avviare la sonda](#avviare-la-sonda).
@tab Docker Compose

Set the probe's `image` in `docker-compose.yml` to `oneuptime/probe:{{PROBE_IMAGE_TAG}}`, then:

```bash
docker compose pull oneuptime-probe
docker compose up -d oneuptime-probe
```
@tab Kubernetes
```bash
kubectl set image deployment/oneuptime-probe oneuptime-probe=oneuptime/probe:{{PROBE_IMAGE_TAG}}
```

Write the same image in `oneuptime-probe.yaml`, so that applying the file again keeps it.
@tab install.sh
```bash
./oneuptime-probe/update.sh
```

`update.sh` is in the probe's folder, `./oneuptime-probe` unless you set `ONEUPTIME_PROBE_DIR`. It asks OneUptime which release it runs, starts the probe from that release's image and writes the release into the probe's `.env`. When OneUptime cannot be reached, it changes nothing and says so. For a probe installed before the install script wrote `update.sh`, run `install.sh` again with the same ID and key.

To keep the probe on OneUptime's release with nobody running `update.sh`, set `ONEUPTIME_PROBE_DAILY_UPDATE=true` when you run `install.sh`: it adds `update.sh` to the crontab of the user who runs it, once a day.
:::

La pagina della sonda mostra la versione che esegue, sotto **Stato della sonda**. Una sonda precedente alla 17.1.0 non può generare i codici di un [segreto di tipo codice monouso](/docs/monitor/monitor-secrets#accedere-con-un-codice-monouso): la sua pagina lo dice, e così il modulo di un monitor che controlla. Lo stesso vale per una sonda troppo vecchia per inviare il corpo della richiesta di un monitor API che sia un array JSON, un singolo valore o testo.

A probe on a later release than OneUptime, such as one started from `oneuptime/probe:release` before a self-hosted OneUptime was upgraded to it, says so on its page too, with the image of OneUptime's release to start it from.

Quando una sonda resta indietro di una o più versioni principali rispetto a OneUptime, i suoi proprietari ricevono un avviso una volta, con ciò che le manca e un link a questa sezione; una sonda senza proprietari avvisa i Proprietari del progetto. Ricevono un nuovo avviso solo quando resta indietro rispetto a una versione principale successiva, o quando torna indietro dopo essere stata aggiornata. Ognuno sceglie come saperlo con **Sonda indietro di una versione principale**, in **Impostazioni utente → Impostazioni notifiche**: all'inizio via email. Una sonda indietro solo di versioni secondarie lo dice nella sua pagina, e nessuno riceve avvisi.

## Cosa invia una sonda quando comunica

Every request the probe sends carries its ID and key, the release it runs and what it can do, and once a minute it checks in with the addresses it knows itself by and what went wrong on it since its last check-in. Nothing else about your network is sent, beyond the results of its checks and what its warnings and errors say.

| Campo | Inviato | Cosa ne fa OneUptime |
| --- | --- | --- |
| `probeVersion` | Con ogni richiesta | Conserva la versione che la sonda esegue. La sua pagina e **Sonde personalizzate** indicano quando è più vecchia di OneUptime, e i suoi proprietari ricevono un avviso una volta quando resta indietro di una versione principale. |
| `probeCapabilities` | Con ogni richiesta | Affida alla sonda solo il lavoro che sa fare. Un controllo che richiede una sonda più recente fallisce, con una frase che dice di aggiornarla. |
| `probeInterfaceAddresses` | Una volta al minuto | Conserva gli indirizzi delle interfacce di rete della sonda, e quelli che le dà `PROBE_HOST_IP_ADDRESSES`. [Eventi di sicurezza](/docs/telemetry/security-events) riconosce da questi le interrogazioni, le scoperte e i controlli dei monitor della sonda nei tuoi flussi di rete, e la blocklist non li blocca mai. Gli indirizzi di loopback, link-local e multicast vengono esclusi. |
| `recentProblems` | With a check-in, when there is something new | Keeps for 24 hours, in Valkey only, the warnings and errors the probe logged (the last 50 at most), each time it could not reach OneUptime, and the settings it printed at startup, sent once and then every hour. Keys and passwords are hidden, as in its log. Its page shows them under **Recent Problems** and **Startup Settings** to Project Owners and Project Admins. Not sent when the probe was started with `PROBE_SEND_RECENT_LOGS=false`. |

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
- **I controlli HTTP dei monitor**: monitor Website, API, Pagina di stato esterna, Custom Code, di certificato SSL, sintetici e di dominio. I monitor di certificato SSL e sintetici usano `HTTPS_PROXY_URL`, oppure `HTTP_PROXY_URL` quando è impostata solo quella.
- **Non gli altri controlli.** Ping, Port, DNS, SNMP e gli altri controlli che non sono HTTP si connettono direttamente.

A `NO_PROXY` entry is a host name (`api.internal`), a domain with a leading dot or `*.` for every name under it (`.internal.example.com`), either of them with a `:port`, an address (`10.0.0.5`, `fd00::5`), an address range (`10.0.0.0/8`, `fd00::/8`), or `*` for everything. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it: list such names too. Every monitor reads the list the same way, and the probe logs a warning at startup for each entry it cannot read, which it ignores. The lowercase names `http_proxy`, `https_proxy` and `no_proxy`, and `HTTP_PROXY` and `HTTPS_PROXY`, work too.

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
| `Cannot assign requested address` | IPv6 è disattivato nel namespace di rete della sonda. Controlla `net.ipv6.conf.all.disable_ipv6` e `net.ipv6.conf.lo.disable_ipv6`: `cat /proc/sys/net/ipv6/conf/all/disable_ipv6` nella sonda stampa `1` quando è disattivato. Con la rete dell'host sono le impostazioni dell'host. |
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

- **Quali host vengono interrogati:** gli host rilevati che non hanno né un nome di sistema SNMP né un nome DNS inverso (PTR), e solo a indirizzi privati (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) o di NAT carrier-grade (`100.64.0.0/10`). Gli indirizzi pubblici non vengono mai interrogati, e un host la cui ricerca DNS inversa dalla sonda ha restituito un nome non riceve mai una query. Un host la cui ricerca è fallita, è scaduta o è stata saltata quando il budget di tempo delle ricerche si è esaurito può comunque essere interrogato, anche se ha un record PTR.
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
| `PROBE_MONITOR_CHECK_TIMEOUT_IN_MS` | `900000` | Scadenza per controllare un monitor, dopo la quale il controllo viene abbandonato e ripetuto al ciclo successivo. Il valore predefinito cresce quando si alza il timeout degli script sintetici, così uno script non viene mai interrotto. |
| `PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Timeout degli script dei monitor sintetici, in millisecondi. |
| `PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED` | `false` | Impostala su `true` per eseguire Chromium, nei monitor sintetici, nella sua sandbox. Attivala solo quando il container della sonda gira con un profilo seccomp che consente la sandbox, come quello di Playwright: senza, Chromium non può avviarsi. Finché è disattivata, la sonda scrive un avviso nel log all'avvio. |
| `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` | `16` | Numero massimo di esecuzioni di monitor sintetici in attesa di uno slot browser su questa sonda prima che smetta di prenderne in carico altre, minimo 1. Il valore predefinito è quattro volte la concorrenza sintetica della sonda (almeno 4). |
| `PROBE_CUSTOM_CODE_MONITOR_SCRIPT_TIMEOUT_IN_MS` | `60000` | Timeout degli script dei monitor Custom Code, in millisecondi. |
| `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` | `false` | Impostala su `true` per permettere ai monitor Website, API, Pagina di stato esterna e Custom Code di questa sonda di raggiungere indirizzi privati. Vedi [Accesso alla rete privata](/docs/self-hosted/private-network-access). |
| `PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED` | `true` | I monitor Certificato SSL, Website e API di questa sonda chiedono all'emittente di un certificato se lo ha revocato, come fanno i browser. Impostala su `false` per smettere di chiedere, per esempio su una sonda senza accesso a Internet. Un emittente che la sonda non riesce a raggiungere non viene mai preso per una revoca: la sonda attende qualche secondo ogni responder che non riesce a raggiungere, circa una volta ogni 5 minuti. Vedi [Monitor certificato SSL](/docs/monitor/ssl-certificate-monitor). |
| `PROBE_CRL_CACHE_MAX_MB` | `64` | Memoria, in megabyte, in cui questa sonda conserva gli elenchi di revoca dei certificati (CRL), minimo 1. Ogni CRL viene conservata fino al successivo aggiornamento del suo emittente, al massimo un'ora, e poi viene scaricata di nuovo solo se è cambiata. Se le CRL usate dai tuoi monitor non ci stanno, la sonda ne scarica alcune prima della scadenza e registra un avviso al massimo una volta all'ora. |
| `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` | `25` | Quanti dispositivi di rete la sonda interroga contemporaneamente. Aumentala per una sonda che interroga molti dispositivi. |
| `PROBE_MAX_CONCURRENT_TRACEROUTES` | `8` | Numero massimo di traceroute che la sonda esegue contemporaneamente dopo controlli di monitor di rete falliti, da 1 a 64. |
| `PROBE_HOLD_RESULTS_WHEN_OFFLINE` | `true` | Set to `false` to report every failed check of a public address while the probe has lost the internet access it had, instead of holding its result until the probe is back. See [When a probe loses its internet access](#when-a-probe-loses-its-internet-access). |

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
| `PROBE_INGEST_MAX_QUEUE_SIZE` | `2000` | Numero massimo di risultati non inviati tenuti in memoria sulla sonda mentre OneUptime è occupato, da 1 a 50000. |
| `PROBE_NETWORK_DEVICE_INGEST_BATCH_SIZE` | `25` | Numero massimo di risultati di polling di dispositivi di rete che la sonda raggruppa in una richiesta batch verso OneUptime, da 1 a 100. |
| `PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS` | `500` | Attesa massima in millisecondi prima che la sonda invii un batch parziale di risultati di dispositivi di rete, da 0 a 10000. |
| `PROBE_NETWORK_DEVICE_INGEST_MAX_QUEUE_SIZE` | `1000` | Numero massimo di risultati di dispositivi di rete non inviati tenuti in memoria sulla sonda mentre OneUptime è occupato, da 1 a 20000. |
| `PROBE_SEND_RECENT_LOGS` | `true` | Set to `false` to send none of the warnings and errors the probe logs, the times it could not reach OneUptime, or its startup settings with its check-ins: they stay in its own log. See [What a probe sends when it checks in](#cosa-invia-una-sonda-quando-comunica). |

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

Il ricevitore syslog inoltra al massimo `PROBE_SYSLOG_RATE_LIMIT_PER_MINUTE` messaggi al minuto, `600` per impostazione predefinita. Oltre questo limite continua a inoltrare i messaggi che legge come eventi di rete, fino ad altrettanti, scarta il resto e scrive nel log quanti ne ha scartati.

`PROBE_NAME` e `PROBE_DESCRIPTION` vengono letti solo dalle sonde che si registrano da sole con `REGISTER_PROBE_KEY`, come le sonde che un'installazione self-hosted esegue per tutti i progetti. Una sonda personalizzata prende nome e descrizione dalla dashboard.

## Risoluzione dei problemi

### Diagnosticare una sonda disconnessa

Una sonda viene segnalata come `Disconnected` quando le sue richieste a OneUptime smettono di andare a buon fine. Il log della sonda dice dove si è bloccata ogni richiesta fallita, quindi raramente devi tirare a indovinare.

Once the probe reaches OneUptime again, you can read the same on its page, without a shell on its host. **Recent Problems** says from when to when it could not reach OneUptime, how many requests failed, where they stalled and how its connectivity self-test went, and lists the warnings and errors it logged. **Startup Settings** shows the environment block it printed at startup. Both are shown to Project Owners and Project Admins, for 24 hours; a global probe's are under **OneUptime Health > Global Probes** in the Admin Dashboard. While the probe cannot reach OneUptime it can send nothing, so read its log.

:::steps
#### Leggere il blocco dell'ambiente stampato all'avvio

Every probe prints one JSON block at boot with the OneUptime URL it is using, its request deadline, its proxy settings, the DNS resolvers it inherited, the Node/OS version, and whether TLS verification has been disabled. Its page shows it under **Startup Settings**. Include this block whenever you report a problem.

#### Trovare il rapporto di errore

Ogni richiesta fallita a OneUptime registra un blocco con `stalledAt` e `whatThisMeans`. `stalledAt` è la fase che la richiesta non ha mai superato:

| `stalledAt` | Cosa significa |
| --- | --- |
| `SocketAssignment` | Niente è uscito dalla macchina. Il pool di socket era saturo, oppure un proxy configurato non ha mai completato il suo tunnel CONNECT. |
| `TcpConnect` | La macchina ha inviato SYN e non ha ricevuto nulla: un firewall o un dispositivo di sicurezza scarta i pacchetti, oppure l'host non è raggiungibile. |
| `TlsHandshake` | TCP si è connesso, TLS non si è mai concluso. Di solito un dispositivo intermedio che ispeziona il TLS. |
| `RequestSend` | Connesso, ma la richiesta non è mai stata scritta per intero: l'altra parte ha smesso di leggere. |
| `WaitingForServerResponse` | La richiesta è stata consegnata e il server non ha restituito nulla. **La rete della sonda va bene**: controlla il server OneUptime, il suo bilanciatore di carico e il suo reverse proxy. |
| `ResponseBody` | Il server ha iniziato a rispondere e si è bloccato a metà. |
| `Unknown` | La sonda non è riuscita a capire dove si è fermata la richiesta. Leggi poi l'autotest di connettività, più sotto. |

Lo stesso blocco riporta anche `deadlineOverrunInMs`. Se una scadenza di 45000ms ha richiesto molto più di 45000ms di tempo reale, era bloccato il processo stesso della sonda: controlla `probeProcess.eventLoopMaxDriftInMs` nel blocco prima di indagare sulla rete.

#### Leggere l'autotest di connettività

Dopo tre errori consecutivi la sonda testa lo stesso server uno strato alla volta (DNS, poi TCP, poi TLS, poi un vero scambio HTTP) e registra ogni fase con i suoi tempi. La prima fase che fallisce è la tua risposta. Quando è configurato un proxy, la sonda testa il tratto fino al proxy, perché è l'unico tratto che fa davvero. Il test viene eseguito al massimo una volta ogni cinque minuti.

#### Tenere d'occhio le richieste lente prima che falliscano

Le richieste che vanno a buon fine ma durano più di `PROBE_API_SLOW_REQUEST_THRESHOLD_IN_MS` vengono registrate con la loro durata. Una sonda che inizia a registrare richieste da 20 secondi si sta avvicinando alla scadenza di 45 secondi.
:::

Sul lato server di OneUptime, anche una richiesta della sonda a cui si risponde lentamente, o che la sonda ha abbandonato prima che fosse inviata una risposta, viene registrata, con l'id della sonda. Quei due log insieme dicono da quale lato della connessione sta il problema.

### Una sonda è in ritardo

Una sonda è **In ritardo** quando i suoi monitor attendono più di un minuto oltre l'orario di controllo, quindi vengono controllati meno spesso di quanto impostato. Il suo **Stato** nella tabella **Sonde personalizzate** indica allora di quanto è in ritardo, per esempio 15 minuti: quanto ha atteso oltre l'orario di controllo il suo monitor che attende da più tempo. La sua pagina indica lo stesso, e da quando, in **Controlli dei monitor**. Per le sonde che un OneUptime self-hosted esegue da sé, lo segnala anche Integrità di OneUptime nel Pannello amministratore, con di quanto e da quando. Lo stesso vale per i dispositivi di rete che interroga: quando attendono più di un minuto oltre l'orario di interrogazione, anche il suo **Stato** mostra **In ritardo**, e la sua pagina mostra **Interrogazioni dei dispositivi di rete** con di quanto e da quando. Un dispositivo che attende il suo turno mantiene allora lo stato dei suoi monitor invece di andare offline, e i proprietari della sonda vengono avvisati una volta: vedi [Monitor dispositivi di rete](/docs/monitor/network-device-monitor#un-dispositivo-alla-volta). Gli amministratori principali vengono avvisati quando una sonda globale resta indietro, e un [monitor dello stato delle sonde](/docs/monitor/probe-status-monitor) può generare un avviso quando una delle tue resta indietro.

Una sonda può restare indietro anche perché OneUptime non le sta affidando il suo lavoro: le repliche App di OneUptime respingono la maggior parte delle richieste di lavoro delle sonde per mancanza di capacità, e tutte le sonde restano indietro insieme. La sua pagina lo dice allora, e da quando, al posto di che cosa cambiare sulla sonda. Sulla sonda non c'è niente da cambiare, e recupererà il ritardo appena OneUptime tornerà a distribuire il lavoro. In un OneUptime self-hosted, Integrità di OneUptime nel Pannello amministratore nomina quelle repliche App e dice che cosa fare, a cominciare dal riavviarle. Gli amministratori principali vengono avvisati dalle loro [Notifiche di interruzione](/docs/emails/email-providers#essere-avvisati-quando-lemail-o-le-sonde-si-fermano), e ognuna di quelle repliche scrive una riga `Probe alarm:` nel suo log.

Una sonda controlla fino a `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitor alla volta, 10 con le impostazioni predefinite, e ne chiede altri appena ha spazio. Chiede i suoi monitor nello stesso momento di ogni minuto, e quando smaltire ciò che è previsto si spinge nel minuto successivo, da lì in poi li chiede prima nel minuto, così i suoi monitor continuano a essere controllati ogni minuto. Resta indietro quando sono previsti più monitor di quanti ne possa controllare, per esempio quando molti dei loro controlli durano fino al timeout. Per farla rimettere in pari:

- Aggiorna la sonda. Una sonda più vecchia chiede i suoi monitor solo una volta al minuto, quindi controlla al massimo `PROBE_MONITORING_WORKERS` × `PROBE_MONITOR_FETCH_LIMIT` monitor al minuto.
- Lasciale controllare più monitor alla volta: aumenta `PROBE_MONITORING_WORKERS`, poi riavvia la sonda. Per le sonde che esegue un OneUptime self-hosted, è `GLOBAL_PROBE_1_MONITORING_WORKERS` in `config.env` con Docker Compose (`GLOBAL_PROBE_2_MONITORING_WORKERS` per la sonda il cui nome è in `GLOBAL_PROBE_2_NAME`), o il `monitoringWorkers` della sonda nei valori del chart Helm.
- Dalle più CPU e memoria, oppure esegui un'altra copia con lo stesso `PROBE_ID` e lo stesso `PROBE_KEY`: le copie si dividono i suoi monitor.

Una sonda interroga fino a `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` dispositivi di rete alla volta, 25 con le impostazioni predefinite, e ne chiede altri appena ha spazio. Resta indietro con loro quando sono previsti più dispositivi di quanti ne possa interrogare, per esempio quando molti non rispondono e le loro interrogazioni durano fino al timeout. Per farla rimettere in pari:

- Aggiorna la sonda. Una sonda più vecchia chiede i suoi dispositivi solo una volta al minuto, quindi ne interroga al massimo `NETWORK_DEVICE_POLL_FETCH_LIMIT` al minuto, 250 per impostazione predefinita.
- Lasciale interrogare più dispositivi alla volta: aumenta `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, poi riavvia la sonda. Per le sonde che esegue un OneUptime self-hosted, è `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` in `config.env` con Docker Compose (`GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY` per la sonda il cui nome è in `GLOBAL_PROBE_2_NAME`), o `networkDevicePollConcurrency` della sonda nei valori del chart Helm.
- Dalle più CPU e memoria, oppure esegui un'altra copia con lo stesso `PROBE_ID` e lo stesso `PROBE_KEY`: le copie si dividono i suoi dispositivi.
- Sposta alcuni dei suoi dispositivi su un'altra sonda.

Finché resta indietro con i suoi dispositivi, la sua pagina dice quanti ne interroga al minuto, quanti dovrebbe interrogarne per interrogare ciascuno con la frequenza impostata, e a quale valore impostare `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`, e su quante copie, per stare al passo. L'avviso che ricevono i suoi proprietari dice lo stesso. Per le sonde che un OneUptime self-hosted esegue da sé, Integrità di OneUptime nel Pannello amministratore dice cosa impostare.

### When a probe loses its internet access

A probe that reaches the internet checks that it still does when it starts and every ten minutes: it asks google.com, facebook.com, microsoft.com, youtube.com and apple.com over HTTPS, through its proxy settings. When it reached one of them and now reaches none, it has lost its way out (a firewall or proxy change, a DNS resolver failing on its host, a NAT gateway outage), and every check of a public address fails with it. The probe then:

- logs one line saying so, and reports when and why with its check-ins: OneUptime Health in the Admin Dashboard names it, and a custom probe's page says so under **Internet Access**;
- holds the results of its failed checks of public addresses until it reaches the sites again, as OneUptime Cloud's probes do, so their monitors keep their status instead of all going down at once. A failed check asks the sites again, so holding starts with the first one. Checks of private addresses (RFC 1918, CGNAT and IPv6 unique-local addresses, single-label names, names ending in `.local` or `.internal`, and names that resolve to such addresses) are still reported, and so is every Test Monitor run.

Set `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` to report every failed check as it is. A probe that has not reached any of these sites since it started, such as one in an air-gapped network, never holds a result: it reports every check as it always did.

When more than one probe checks the same monitors, OneUptime also names a probe that fails what the others pass: more than 80% of its checks of at least 10 monitors that another probe saw up in the last 10 minutes. OneUptime Health says so, and a custom probe's page under **Other Probes**.

### Altri problemi

:::details La sonda si ferma subito dopo l'avvio
Its log names what is missing: `PROBE_KEY is not set`, `Neither ONEUPTIME_URL nor PROBE_INGEST_URL is set`, or `PROBE_ID is not set`. When all three are set but the ID and key do not match a probe, OneUptime refuses them and the probe stops at once, with OneUptime's answer in its log: `No probe has this ID and key`. Copy the ID and key again with **Show ID and Key**.

When the ID is a probe's and the key is not its key, the probe's page says so too, under its connection status: when the probe was last refused, and from which address, for 24 hours.
:::

:::details The probe started while OneUptime could not be reached
It keeps trying, and connects as soon as OneUptime answers: 30 seconds after the first failure, then twice as long after each one, up to every 5 minutes. Each failure is logged with what went wrong and when the probe tries again, starting `Failed to register probe`. Until it connects, `/status/ready` answers that it is not registered yet.
:::

:::details The probe is Disconnected after its host restarted
It was started without a restart policy, so it stayed stopped. Start it with `docker start oneuptime-probe`, then give it the policy with `docker update --restart unless-stopped oneuptime-probe`, so that it starts by itself after the next restart.
:::

:::details La sonda funzionava finché qualcuno non ne ha reimpostato la chiave
**Reimposta la chiave della sonda**, nella pagina della sonda, crea una nuova chiave e quella vecchia smette subito di funzionare. Copia la nuova chiave con **Mostra ID e chiave**, impostala come `PROBE_KEY` e riavvia la sonda.

Until then, the probe's page says so under its connection status: when the probe was last refused, from which address, and that the key it sends is the one it had before the reset.
:::

:::details A self-hosted global probe shows twice, and the old one stays Disconnected
A global probe is known by its key alone. Started with a new key, it registers as a new global probe of the same name, and every monitor stays on the old one, which stays **Disconnected**. This happens when the key is generated again, for example by the Helm chart under Argo CD or `helm template` without `gitops: argocd`. The server's log then names the new probe and says what to do. OneUptime never moves the monitors on its own: anyone with `REGISTER_PROBE_KEY` can register a probe of any name, so a name proves nothing. New monitors are no longer given a global probe that has been **Disconnected** for more than a day.

To get the monitors checked again, do one of these in the Admin Dashboard, under **Settings > Global Probes**:

- Give the probe its old key back. Pick **Show ID and Key** on the old row, set that key as the probe's `PROBE_KEY` (the probe's `key` in the Helm chart's values, or `GLOBAL_PROBE_1_KEY` in `config.env`), restart the probe, then delete the new row.
- Or pick **Move Monitors** on the old row and choose the new probe. Every monitor of the old probe, in every project, moves to it in one step. A monitor that already runs on both keeps both. Then delete the old row.

Pin the key so it does not change again: with the Helm chart, set the probe's `key` or `existingSecret`, or `gitops: argocd` (see the chart's [Argo CD and `helm template`](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#argo-cd-and-helm-template)).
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
