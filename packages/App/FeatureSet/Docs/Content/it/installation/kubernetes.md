# Kubernetes e Helm

Esegui OneUptime sul tuo cluster Kubernetes con il chart Helm. Il tuo server OneUptime serve questa pagina da sé, quindi si apre anche senza accesso a internet e descrive il chart della versione che esegui. Ogni valore che il chart accetta è nella documentazione del chart, su [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Installare il chart](#installare-il-chart): Un file di valori e due comandi.
- [Fare il backup dei tuoi dati](#fare-il-backup-dei-tuoi-dati): PostgreSQL e ClickHouse, su uno storage fuori dal cluster.
- [Conservare le chiavi](#conservare-le-chiavi): Ciò senza cui i tuoi backup non si possono leggere.
- [Sorvegliare OneUptime dall'esterno](#sorvegliare-oneuptime-dallesterno): Sapere quando si ferma, da un altro posto.
:::

## Installare il chart

Crea un `values.yaml` con il nome di dominio o l'indirizzo IP che verrà usato, senza `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
```

Poi installa il chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Ha funzionato quando** `kubectl get pods` mostra ogni pod `Running` e l'indirizzo apre OneUptime. La [Guida al self-hosting](/docs/installation/self-hosting-guide) prosegue da lì: HTTPS, l'account di amministrazione, poi email, SMS e chiamate.

Per verificarlo dall'interno del cluster, esegui `helm test my-oneuptime --logs`. Chiede a OneUptime che cosa non va in lui, come un database che non riesce a raggiungere o una migrazione fallita, e stampa ogni problema con la sua soluzione. I passi di configurazione che un server nuovo ha ancora aperti, come l'email e HTTPS, vengono elencati e non lo fanno fallire.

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

Con questa pianificazione il backup di PostgreSQL si fa ogni giorno alle 03:00. CloudNativePG non elimina i vecchi snapshot dei volumi: elimina tu quelli che non ti servono più.

### Informare OneUptime dei tuoi backup

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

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
                  - node
                  - /usr/src/app/scripts/backup-check-in.js
                  - succeeded
                onError: Continue
```

With any other tool, end the script that runs your backups with the command, so that a failed backup says so too:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js "$outcome"
```

If your backups cannot run the command, click **This server is backed up** on the Backups item instead, and OneUptime takes your word for it.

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

Punta anche un monitor HTTP su `https://<host>/status/health`. Risponde `200` finché niente in **Integrità di OneUptime** va sistemato, e `503` finché qualcosa va sistemato, o finché OneUptime non può dirlo. Non richiede l'accesso, quindi non dice più di `ok`, `degraded` o `unknown`. `/status/database`, `/status/global-cache` e `/status/analytics-database` rispondono `200` finché PostgreSQL, Valkey e ClickHouse rispondono.

## Passi successivi

:::cards
- [Guida al self-hosting](/docs/installation/self-hosting-guide): Da un cluster vuoto a un server che ti avvisa.
- [Aggiornamento](/docs/installation/upgrading): Fai un backup prima di ogni aggiornamento.
- [Backup](/docs/installation/backups): I backup pianificati dell'Enterprise Edition.
:::
