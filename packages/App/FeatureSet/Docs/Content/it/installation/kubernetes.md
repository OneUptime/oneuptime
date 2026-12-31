# Kubernetes e Helm

Esegui OneUptime sul tuo cluster Kubernetes con il chart Helm. Il tuo server OneUptime serve questa pagina da sé, quindi si apre anche senza accesso a internet e descrive il chart della versione che esegui. Ogni valore che il chart accetta è nella documentazione del chart, su [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Installare il chart](#installare-il-chart): Un file di valori e due comandi.
- [Fare il backup dei tuoi dati](#fare-il-backup-dei-tuoi-dati): PostgreSQL e ClickHouse, su uno storage fuori dal cluster.
- [Conservare le chiavi](#conservare-le-chiavi): Ciò senza cui i tuoi backup non si possono leggere.
- [Sorvegliare OneUptime dall'esterno](#sorvegliare-oneuptime-dallesterno): Sapere quando si ferma, da un altro posto.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): diagnose.sh, i log dei pod, Integrità di OneUptime e cosa controllare per primo.
:::

## Installare il chart

Crea un `values.yaml` con il nome di dominio o l'indirizzo IP che verrà usato, senza `http://`, e la dimensione con cui eseguirlo:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` dimensiona ogni pod e ogni volume. `small` esegue un pod per ogni servizio, per un team o una prova. `medium` ne esegue due per ogni servizio, con l'autoscaling, per la produzione. Con `scale: auto`, il chart sceglie tra i due in base ai nodi del tuo cluster. [Dimensionamento](/docs/installation/sizing) indica quanta telemetria conserva ciascuno. Senza `scale`, ogni servizio esegue un pod con poca CPU e poca memoria, e le note di installazione dicono che cosa resta escluso. Oppure lascia che uno script legga il tuo cluster e scriva `values.yaml` per te: vedi [Oppure fallo scrivere a configure.sh](#oppure-fallo-scrivere-a-configuresh).

Poi installa il chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Ha funzionato quando** `kubectl get pods` mostra ogni pod `Running` e l'indirizzo apre OneUptime. La [Guida al self-hosting](/docs/installation/self-hosting-guide) prosegue da lì: HTTPS, l'account di amministrazione, poi email, SMS e chiamate.

Per verificarlo dall'interno del cluster, esegui `helm test my-oneuptime --logs`. Chiede a OneUptime che cosa non va in lui, come un database che non riesce a raggiungere o una migrazione fallita, e stampa ogni problema con la sua soluzione. I passi di configurazione che un server nuovo ha ancora aperti, come l'email e HTTPS, vengono elencati e non lo fanno fallire.

### Oppure fallo scrivere a configure.sh

`configure.sh` legge il tuo cluster, pone le stesse domande dell'installer Docker Compose e scrive un `values.yaml` commentato per il chart:

```bash
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

Chiede l'indirizzo che gli utenti apriranno; come raggiungono OneUptime (il load balancer proprio del chart, il tuo controller ingress, il tuo Gateway o una porta su ogni nodo); dove termina HTTPS (al gateway del chart con un certificato Let's Encrypt, al tuo controller ingress, Gateway o proxy, oppure da nessuna parte); la dimensione; eventuali database tuoi; e se il chart viene installato da uno strumento GitOps. Ogni domanda propone la risposta adatta al cluster letto.

Legge il cluster del contesto corrente di `kubectl` con `kubectl get` e non vi modifica nulla:

- i nodi, per vedere su quale cloud girano e che cosa sceglierebbe `scale: auto` da essi;
- se un Service di tipo `LoadBalancer` riceve un indirizzo lì: i load balancer di un cloud, MetalLB o Cilium;
- le classi ingress, i Gateway e i ClusterIssuer di cert-manager;
- le StorageClass: quando nessuna è predefinita, lo segnala e propone quelle presenti;
- il livello di Pod Security del namespace e se il cluster è OpenShift o GKE Autopilot;
- se KEDA o CloudNativePG è già in esecuzione lì;
- a cosa risolve l'indirizzo.

I valori che scrive indicano con una sola parola ciascuno come gli utenti raggiungono OneUptime e dove termina TLS, `exposure` e `tls`, con un commento su ogni impostazione. Li verifica rispetto al chart con `helm template`, poi stampa il comando `helm upgrade --install` che installa OneUptime con essi. Non chiede alcuna password e non ne scrive nessuna su file. I tuoi database esterni e uno strumento GitOps che renderizza il chart con `helm template` richiedono dei Secret, e per quelli scrive `oneuptime-secrets.sh`, i comandi `kubectl create secret` da eseguire una volta prima della prima installazione.

Per eseguirlo senza domande, ad esempio in CI, imposta `ONEUPTIME_HOST` e qualsiasi altra risposta come variabile; `bash configure.sh --help` le elenca:

```bash
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

Richiede `kubectl` e `helm`, e bash 3.2 o successivo, il `/bin/bash` di macOS. Senza un cluster raggiungibile, scrive i valori a partire dalle sole tue risposte.

### Creare l'account di amministrazione

Il primo account di un server nuovo ne diventa l'amministratore principale, e solo il link di registrazione che contiene il token di configurazione del server può crearlo. Il chart tiene il token nel Secret `my-oneuptime-secrets`, e `helm install` stampa il comando che stampa il link:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Perché OneUptime crei l'account all'avvio, senza browser, metti la sua password in un Secret e indicalo in `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Quando il server ha un account, nessuno dei due viene più usato e puoi eliminare quel Secret. Per avere la registrazione disattivata fin dal primo avvio, così che solo le persone invitate in un progetto possano creare un account, imposta anche `disableSignup: true`. OneUptime lo legge una volta sola, finché il server è nuovo: da lì in poi decide **Consenti la registrazione** in **Impostazioni > Autenticazione** dell'Admin Dashboard.

### Controllare l'installazione

Quando qualcosa non funziona, esegui `diagnose.sh` su un computer il cui `kubectl` raggiunge il cluster. Controlla un'installazione Helm come il doctor controlla Docker Compose: ogni pod e perché uno non si avvia, un aggiornamento bloccato, PostgreSQL, ClickHouse e Valkey, che cosa OneUptime dice che non va in lui, l'indirizzo che le persone aprono e il suo certificato, e l'ingress. Si limita a leggere, e termina con ciò che ha trovato, dal problema più grave, ciascuno con la sua soluzione. Ogni OneUptime serve lo script della propria versione:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Trova da sé la release e il suo namespace; indicali con `--namespace` e `--release` quando non ci riesce. Finché OneUptime non risponde, scarica lo script da `https://oneuptime.com/install/diagnose`, quello dell'ultima versione, che controlla anche le versioni precedenti. Esce con `1` quando qualcosa va sistemato, e con `2` quando non è riuscito a eseguire un controllo.

### Controllarla senza bash

Su un computer senza bash, Windows compreso, la [CLI di OneUptime](/docs/cli/index) controlla la release con il solo `kubectl`:

```bash
oneuptime doctor --kubernetes
```

Trova la release e il suo namespace come fa `diagnose.sh`, e accetta `--namespace`, `--release`, `--context`, `--logs` e `--json` come lui. Controlla ciò che si guasta per primo, con gli id che `diagnose.sh` dà ai suoi risultati e gli stessi codici di uscita: ogni pod e perché uno non si avvia, i nodi, il Job di migrazione di un aggiornamento, i volumi, l'autoscaling, ciò che il chart ha trovato nei tuoi valori, che cosa OneUptime dice che non va in lui e l'indirizzo che le persone aprono, dal tuo computer. `diagnose.sh` controlla anche i database dall'interno dei loro pod, l'uso delle risorse e l'ingress, e scrive il pacchetto di supporto.

## Fare il backup dei tuoi dati

OneUptime tiene i suoi dati sui volumi persistenti del cluster: PostgreSQL contiene i tuoi progetti, monitor, incidenti, pagine di stato e utenti, e ClickHouse i tuoi log, trace e metriche. Fai il backup di entrambi su uno storage fuori dal cluster, in uno di questi modi:

- **I backup pianificati dell'Enterprise Edition.** Configurali nell'Admin Dashboard, in **Impostazioni > Backup**. Vedi [Backup](/docs/installation/backups).
- **I backup dei volumi persistenti del tuo provider cloud**, come gli snapshot pianificati dei dischi di PostgreSQL e di ClickHouse.
- **I backup con snapshot dei volumi di CloudNativePG**, quando PostgreSQL gira sull'operatore CloudNativePG. Attivali in `values.yaml`, poi applica la modifica:

```yaml title="values.yaml"
postgresOperator:
  cnpg:
    enabled: true
    backup:
      enabled: true
      schedule: "0 0 3 * * *"
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Con questa pianificazione il backup di PostgreSQL si fa ogni giorno alle 03:00. CloudNativePG non elimina i vecchi snapshot dei volumi: elimina tu quelli che non ti servono più. [Ripristino di emergenza](/docs/installation/disaster-recovery) indica quanto può perdere ciascun modo, e come provare un ripristino.

### Informare OneUptime dei tuoi backup

OneUptime non vede i tuoi snapshot se non sono loro a dirglielo. Fai eseguire questo comando al tuo strumento di backup ogni volta che un backup finisce, con `failed` al posto di `succeeded` per uno non riuscito:

```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
```

Il comando viene eseguito nel pod app di OneUptime, che ha la chiave del cluster, e dice a OneUptime che un backup è appena finito. Eseguilo ovunque `kubectl` raggiunga il tuo cluster.

Il comando può anche indicare quanto era grande il backup, con `--size-bytes`, e quando è finito, con `--finished-at`, ad esempio `--finished-at 2026-12-04T03:00:00Z`. Senza `--finished-at`, OneUptime prende l'ora in cui viene eseguito il comando.

La voce Backup della pagina **Configurazione del server** dell'Admin Dashboard mostra allora quando è finito l'ultimo backup. Lo dice quando l'ultimo è fallito, e mostra i tuoi backup come non aggiornati quando nessuno è finito da 7 giorni.

Con i backup di CloudNativePG attivi, il chart lo dice a OneUptime al posto tuo: ogni ora, un piccolo CronJob riferisce com'è andato il più recente. Per disattivarlo, imposta `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false`.

Con Velero, aggiungi un hook post-backup al tuo Schedule. Velero lo esegue nel pod app di OneUptime, che ha la chiave del cluster, dopo aver fatto il backup di quel pod. Dice a OneUptime che un backup c'è stato, ma non se ogni sua parte ha funzionato:

```yaml title="velero-schedule.yaml"
apiVersion: velero.io/v1
kind: Schedule
metadata:
  name: oneuptime
  namespace: velero
spec:
  schedule: "0 3 * * *"
  template:
    includedNamespaces:
      - default # OneUptime's namespace
    hooks:
      resources:
        - name: tell-oneuptime
          labelSelector:
            matchLabels:
              app: my-oneuptime-app
          post:
            - exec:
                container: my-oneuptime-app
                command:
                  - /usr/local/bin/oneuptime
                  - backup-check-in
                  - succeeded
                onError: Continue
```

Con qualsiasi altro strumento, termina con il comando lo script che esegue i tuoi backup, così che anche un backup fallito lo segnali:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"
```

Se i tuoi backup non possono eseguire il comando, fai invece clic su **Questo server ha i backup** nella voce Backup, e OneUptime si fida della tua parola.

## Conservare le chiavi

Ciò che OneUptime cifra si può leggere solo con l'`encryptionSecret` con cui è stato cifrato. Imposta tu `oneuptimeSecret` ed `encryptionSecret` in `values.yaml`, così che nessun aggiornamento li sostituisca, e tienine una copia con i tuoi backup, fuori dal cluster:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Sorvegliare OneUptime dall'esterno

OneUptime avvisa i suoi amministratori principali quando la sua email, le sue sonde o i suoi database si guastano, ma li avvisa dall'interno. Quando il cluster, PostgreSQL, Valkey o i pod dei worker si fermano, niente al suo interno può avvisare qualcuno. Perciò sorveglialo anche da un altro posto: da OneUptime Cloud, da un secondo OneUptime o da qualsiasi servizio di uptime.

Invia un heartbeat: una richiesta che OneUptime invia ogni minuto finché sta bene, cioè finché PostgreSQL, ClickHouse e Valkey rispondono e un server prende i suoi job in background. Su OneUptime Cloud o su un altro OneUptime, [crea un monitor di richieste in arrivo](/docs/monitor/incoming-request-monitor#creare-un-monitor-di-richieste-in-arrivo) che va offline quando non arriva nessuna richiesta, come in [Avvisare quando i ping si fermano](/docs/monitor/incoming-request-monitor#segnare-offline-se-non-arriva-un-heartbeat-in-10-minuti-un-interruttore-a-uomo-morto). Metti il suo URL di heartbeat in `values.yaml`, poi applica la modifica:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Ogni richiesta è un POST della versione di OneUptime, e nient'altro. La parte alta di **Integrità di OneUptime** nell'Admin Dashboard mostra quando è stata inviata l'ultima e che cosa ha risposto l'URL.

Se il progetto del monitor [richiede un segreto a ogni richiesta](/docs/monitor/incoming-request-monitor#richiedere-un-segreto-a-ogni-richiesta), o se un altro servizio chiede un token bearer, imposta anche quel segreto. Ogni richiesta lo porta allora, come `Authorization: Bearer`, e nessun altro indirizzo lo riceve:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  heartbeatSecret: YOUR_SECRET
```

Senza segreto, o con uno sbagliato, un progetto del genere risponde `401`, e **Integrità di OneUptime** lo segnala.

L'URL contiene la chiave del monitor, quindi il chart lo tiene in un Secret, come il segreto, e i pod di OneUptime leggono entrambi da lì. Per usare invece un tuo Secret, mettici l'URL sotto la chiave `heartbeatUrl` e il segreto, se c'è, sotto `heartbeatSecret`. Poi indica solo quel Secret:

```yaml title="values.yaml"
selfMonitoring:
  existingSecret:
    name: oneuptime-heartbeat
```

Punta anche un monitor HTTP su `https://<host>/status/health`. Risponde `200` finché niente in **Integrità di OneUptime** va sistemato, e `503` finché qualcosa va sistemato, o finché OneUptime non può dirlo. Non richiede l'accesso, quindi non dice più di `ok`, `degraded` o `unknown`. `/status/database`, `/status/global-cache` e `/status/analytics-database` rispondono `200` finché PostgreSQL, Valkey e ClickHouse rispondono.

## Risoluzione dei problemi

Inizia con [`diagnose.sh`](#controllare-linstallazione), su un computer il cui `kubectl` raggiunge il cluster. Controlla i pod, i database, i volumi, l'ingress e l'indirizzo che le persone aprono, poi stampa che cosa OneUptime dice che non va in lui, ciascun problema con la sua soluzione e un link alla sua guida:

```bash
bash diagnose.sh
```

L'Admin Dashboard elenca gli stessi problemi in cima a **Integrità di OneUptime**, e [Integrità di OneUptime](/docs/self-hosted/oneuptime-health) spiega ciascuno, con i comandi che lo confermano e lo risolvono. `helm test my-oneuptime --logs` li chiede a OneUptime dall'interno del cluster, senza nulla da scaricare.

Per vedere anche gli errori che ciascun pod di OneUptime ha registrato nell'ultima ora, ogni riga con il suo pod e la sua ora, aggiungi `--logs`. `--since` legge più indietro, e `--component` legge i pod di un solo componente, come quelli di nginx:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

Legge ogni replica e ogni container, anche gli init container, e per un container che si è riavviato, l'esecuzione precedente al riavvio, il cui log dice perché si è fermato. Ogni componente mostra i suoi ultimi 10 errori e quanti erano. Senza lo script, `kubectl` legge gli stessi log, perché ogni pod di OneUptime porta l'etichetta `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

Con un'etichetta, `kubectl logs` legge solo le ultime 10 righe di ogni log a meno che `--tail=-1` non dica altrimenti, e si ferma al primo pod ancora in avvio a meno che `--ignore-errors` non dica altrimenti.

### Di cosa avvisa il chart

`helm install` e `helm upgrade` terminano con gli avvisi del chart sui tuoi valori: email in arrivo rifiutate, impostazioni che non raggiungono più la cache, una seconda via d'accesso che aggira il tuo ingress controller, un autoscaling che non può funzionare, e altro. In un log di CI scorrono via, e Argo CD e Flux non li mostrano mai. Il chart li scrive anche nella ConfigMap `<release>-chart-findings`, che i pod app montano: **Integrità di OneUptime** elenca ogni avviso con la sua soluzione, e `diagnose.sh` li stampa prima di ogni altra cosa.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

Cambia nei tuoi valori Helm il valore che ogni avviso nomina ed esegui `helm upgrade`, oppure sincronizza l'applicazione in Argo CD: un avviso sparisce quando il chart viene generato senza di esso. Quando **Integrità di OneUptime** dice che non è riuscita a leggerli, esegui di nuovo `helm upgrade` o la sincronizzazione, così che il chart riscriva la ConfigMap.

### I pod non sono pronti

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** nessun nodo ha la CPU o la memoria che il pod chiede, oppure il suo volume claim non è associato. `kubectl describe pod` dice quale delle due.
- **Running, ma non pronto:** all'avvio, ogni pod dell'app, dei worker, del telemetry writer e dell'ingest attende finché PostgreSQL non risponde, così Kubernetes non lo riavvia. Il suo log dice perché attende, ad esempio una password che il database rifiuta. Correggi nei tuoi valori Helm ciò che la riga indica, poi esegui `helm upgrade`. Nessun pod attende ClickHouse o Valkey: quando uno dei due non risponde, lo dicono il log del pod e **OneUptime Health**. Dopo un aggiornamento, i nuovi pod attendono anche le migrazioni della release: vedi [Il Job migrate è fallito](#il-job-migrate-è-fallito).
- **CrashLoopBackOff:** il log dell'esecuzione precedente all'ultimo riavvio dice perché si è fermato, e `diagnose.sh` nomina il container, come è finita la sua ultima esecuzione e la prima riga di errore del log di quell'esecuzione. `OOMKilled` in `kubectl describe pod` significa che gli serve più memoria: aumenta `resources.limits.memory` nella sua sezione dei tuoi valori Helm, poi esegui `helm upgrade`.
- **ImagePullBackOff:** il cluster non riesce a scaricare l'immagine. Controlla che i suoi nodi raggiungano il registry.

Che cosa attendono i pod dell'app, nel loro log:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### Il Job migrate è fallito

Con il valore predefinito del chart `migrate.hook: false`, `helm upgrade` ritorna subito: il Job migrate applica in background le migrazioni del database della nuova release, e i nuovi pod le attendono, non pronti, mentre i vecchi pod continuano a servire. Con `migrate.hook: true`, `helm upgrade` attende il Job, e fallisce quando il Job fallisce. `diagnose.sh` dice quando il Job è fallito, con la fine del suo log, o è in esecuzione da più di 15 minuti. Leggi il suo log:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

Correggi ciò che il log indica, poi esegui di nuovo le migrazioni, come mostra [Eseguire di nuovo le migrazioni](/docs/installation/upgrading#eseguire-di-nuovo-le-migrazioni).

### L'indirizzo non si apre, o il suo certificato non è attendibile

`diagnose.sh` interroga l'indirizzo che le persone aprono, dall'interno del cluster e dal tuo computer, e dice che cosa ha trovato. Poi guarda che cosa sta davanti a OneUptime:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

Con un tuo ingress controller (`ingress.enabled`), controlla che l'Ingress abbia un indirizzo e che il suo host sia il tuo `host`. Con cert-manager, `kubectl describe certificate` dice perché un certificato non è stato emesso o rinnovato. [Attivare HTTPS](/docs/installation/self-hosting-guide#attivare-https) copre ogni modo.

### Un volume è pieno

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Aumenta la dimensione del volume nei tuoi valori Helm, `postgresql.primary.persistence.size` o `clickhouse.persistence.size`, poi esegui `helm upgrade`: il chart fa crescere il claim sul posto quando la sua storage class lo consente. La pulizia automatica, nella pagina **ClickHouse** di Integrità di OneUptime, evita che il disco di ClickHouse si riempia.

### I job in background non vengono eseguiti

I pod `app` eseguono i job in background, a meno che `worker.enabled` non li sposti nei pod `my-oneuptime-worker`. Finché nessun pod prende i job di una coda, gli avvisi di reperibilità e le notifiche restano in attesa:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[Quando nessun server elabora le code](/docs/self-hosted/architecture#quando-nessun-server-elabora-le-code) dice come farle riprendere.

### Gli aggiornamenti in tempo reale non raggiungono il browser

Le pagine si aggiornano da sole tramite un WebSocket verso `/realtime/socket`, o tramite long polling dove un WebSocket non riesce ad aprirsi. Il gateway del chart li inoltra entrambi, e tiene su un solo pod app le richieste di long polling di ogni pagina. Dietro un tuo ingress controller, controlla che:

- l'Ingress punti al gateway, come fa a meno che tu non imposti `ingress.serviceName`;
- il controller inoltri gli header `Upgrade` e `Connection`: ingress-nginx e Traefik lo fanno per impostazione predefinita;
- il controller tenga aperta una connessione per più di un minuto. Con `ingress.className: nginx` il chart imposta timeout di 300 secondi. Per un altro controller, imposta i suoi timeout di lettura e di invio sopra i 60 secondi in `ingress.annotations`, poi esegui `helm upgrade`.

La parte alta di **Integrità di OneUptime** verifica gli aggiornamenti in tempo reale dal tuo browser, e dice che cosa li ha fermati.

## Passi successivi

:::cards
- [Guida al self-hosting](/docs/installation/self-hosting-guide): Da un cluster vuoto a un server che ti avvisa.
- [Aggiornamento](/docs/installation/upgrading): Fai un backup prima di ogni aggiornamento.
- [Backup](/docs/installation/backups): I backup pianificati dell'Enterprise Edition.
- [Trasferire OneUptime](/docs/installation/move): Da Docker Compose o da un altro cluster, con i tuoi dati e le tue chiavi.
:::
