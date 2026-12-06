# Kubernetes e Helm

Execute o OneUptime no seu próprio cluster Kubernetes com o chart do Helm. O seu servidor OneUptime serve esta página ele mesmo, por isso ela abre sem acesso à internet e descreve o chart da versão que você executa. Cada valor que o chart aceita está na documentação do próprio chart, no [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Instalar o chart](#instalar-o-chart): Um arquivo de valores e dois comandos.
- [Fazer backup dos seus dados](#fazer-backup-dos-seus-dados): PostgreSQL e ClickHouse, num armazenamento fora do cluster.
- [Guardar as suas chaves](#guardar-as-suas-chaves): Aquilo sem o qual os seus backups não podem ser lidos.
- [Monitorar o OneUptime de fora](#monitorar-o-oneuptime-de-fora): Saiba quando ele para, a partir de outro lugar.
- [Troubleshooting](#troubleshooting): diagnose.sh, the pods' logs, OneUptime Health, and what to check first.
:::

## Instalar o chart

Crie um `values.yaml` com o nome de domínio ou o endereço IP que as pessoas vão usar, sem `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` sizes every pod and volume. `small` runs one pod of each service, for one team or a trial. `medium` runs two of each, with autoscaling, for production. With `scale: auto`, the chart chooses between the two from your cluster's nodes. [Sizing](/docs/installation/sizing) says how much telemetry each keeps. Without `scale`, each service runs one pod with little CPU and memory, and the install notes say what that leaves out.

Depois instale o chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Funcionou quando** `kubectl get pods` mostra todos os pods `Running` e o endereço abre o OneUptime. O [Guia de auto-hospedagem](/docs/installation/self-hosting-guide) continua a partir daí: HTTPS, a conta de administração e o e-mail, os SMS e as chamadas.

Para verificar de dentro do cluster, execute `helm test my-oneuptime --logs`. Ele pergunta ao OneUptime o que há de errado com ele, como um banco de dados que ele não alcança ou uma migração que falhou, e mostra cada problema com a sua correção. As etapas de configuração que um servidor novo ainda tem em aberto, como o e-mail e o HTTPS, são listadas e não o fazem falhar.

### Criar a conta de administração

A primeira conta de um servidor novo passa a ser o administrador principal dele, e só o link de cadastro que contém o token de configuração do servidor pode criá-la. O chart guarda o token no Secret `my-oneuptime-secrets`, e o `helm install` mostra o comando que mostra o link:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Para que o OneUptime crie a conta ao iniciar, sem navegador, coloque a senha dela em um Secret e indique esse Secret no `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Quando o servidor já tem uma conta, nenhum dos dois é usado, e você pode apagar esse Secret. Para que o cadastro fique desligado desde a primeira inicialização, de modo que só pessoas convidadas para um projeto possam criar uma conta, defina também `disableSignup: true`. O OneUptime lê isso uma vez, enquanto o servidor é novo: daí em diante, quem decide é **Permitir cadastro** em **Configurações > Autenticação** no Admin Dashboard.

### Check your installation

When something does not work, run `diagnose.sh` on a computer whose `kubectl` reaches the cluster. It checks a Helm install as the doctor checks Docker Compose: every pod and why one does not start, an upgrade that is stuck, PostgreSQL, ClickHouse and Valkey, what OneUptime says is wrong with itself, the address people open and its certificate, and the ingress. It only reads, and it ends with what it found, worst first, each with its fix. Every OneUptime serves the script of its own release:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

It finds the release and its namespace itself; name them with `--namespace` and `--release` when it cannot. While OneUptime does not answer, download the script from `https://oneuptime.com/install/diagnose`, the latest release's, which checks earlier releases too. It exits with `1` when something needs fixing, and with `2` when it could not run a check.

### Check it without bash

On a computer without bash, Windows included, the [OneUptime CLI](/docs/cli/index) checks the release with `kubectl` alone:

```bash
oneuptime doctor --kubernetes
```

It finds the release and its namespace as `diagnose.sh` does, and takes `--namespace`, `--release`, `--context`, `--logs` and `--json` as it does. It checks what goes wrong first, with the ids `diagnose.sh` gives its findings and the same exit codes: each pod and why one does not start, the nodes, the migrate Job of an upgrade, the volumes, autoscaling, what the chart found in your values, what OneUptime says is wrong with itself, and the address people open, from your computer. `diagnose.sh` also checks the databases from inside their pods, resource use and the ingress, and writes the support bundle.

## Fazer backup dos seus dados

O OneUptime guarda os seus dados nos volumes persistentes do cluster: o PostgreSQL contém os seus projetos, monitores, incidentes, páginas de status e usuários, e o ClickHouse os seus logs, traces e métricas. Faça backup dos dois num armazenamento fora do cluster, de uma destas formas:

- **Os backups agendados da Enterprise Edition.** Configure-os no Admin Dashboard, em **Configurações > Backups**. Veja [Backups](/docs/installation/backups).
- **Os backups dos volumes persistentes do seu provedor de nuvem**, como snapshots agendados dos discos do PostgreSQL e do ClickHouse.
- **Os backups por snapshot de volume do CloudNativePG**, quando o PostgreSQL roda no operador CloudNativePG. Ative-os no `values.yaml` e depois aplique a mudança:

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

Com este agendamento, o backup do PostgreSQL é feito todos os dias às 03:00. O CloudNativePG não apaga os snapshots de volume antigos, por isso apague você mesmo os que já não precisa. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

### Avisar o OneUptime sobre os seus backups

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

O item Backups da página **Configuração do servidor** do Admin Dashboard mostra então quando o último backup terminou. Ele avisa quando o último falhou e mostra os seus backups como desatualizados quando nenhum termina há 7 dias.

Com os backups do CloudNativePG ligados, o chart avisa o OneUptime por você: a cada hora, um pequeno CronJob informa como foi o mais recente. Para desligar isso, defina `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false`.

Com o Velero, adicione um hook pós-backup ao seu Schedule. O Velero o executa no pod do app do OneUptime, que tem a chave do cluster, depois de fazer o backup desse pod. Ele diz ao OneUptime que um backup rodou, mas não se cada parte dele funcionou:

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

## Guardar as suas chaves

O que o OneUptime cifra só pode ser lido com o `encryptionSecret` com que foi cifrado. Defina você mesmo `oneuptimeSecret` e `encryptionSecret` no `values.yaml`, para que nenhuma atualização os substitua, e guarde uma cópia com os seus backups, fora do cluster:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Monitorar o OneUptime de fora

O OneUptime avisa os seus administradores principais quando o e-mail, as sondas ou os bancos de dados dele falham, mas avisa de dentro. Quando o cluster, o PostgreSQL, o Valkey ou os pods de worker param, nada dentro dele consegue avisar ninguém. Por isso, monitore-o também de outro lugar: do OneUptime Cloud, de um segundo OneUptime ou de qualquer serviço de disponibilidade.

Envie um heartbeat: uma requisição que o OneUptime envia a cada minuto enquanto está bem, ou seja, enquanto o PostgreSQL, o ClickHouse e o Valkey respondem e um servidor assume os seus jobs em segundo plano. No OneUptime Cloud ou em outro OneUptime, [crie um monitor de requisições recebidas](/docs/monitor/incoming-request-monitor#criar-um-monitor-de-requisições-recebidas) que fique offline quando nenhuma requisição chegar, como em [Alertar quando os pings param](/docs/monitor/incoming-request-monitor#marcar-como-offline-se-não-houver-heartbeat-em-10-minutos-um-interruptor-de-homem-morto). Coloque a URL de heartbeat dele no `values.yaml` e depois aplique a mudança:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Cada requisição é um POST da versão do OneUptime, e nada mais. O topo de **Integridade do OneUptime** no Admin Dashboard mostra quando a última foi enviada e o que a URL respondeu.

Aponte também um monitor HTTP para `https://<host>/status/health`. Ele responde `200` enquanto nada em **Integridade do OneUptime** precisar de correção, e `503` enquanto algo precisar, ou enquanto o OneUptime não souber dizer. Ele não exige login, então não diz mais do que `ok`, `degraded` ou `unknown`. `/status/database`, `/status/global-cache` e `/status/analytics-database` respondem `200` enquanto o PostgreSQL, o Valkey e o ClickHouse respondem.

## Troubleshooting

Start with [`diagnose.sh`](#check-your-installation), on a computer whose `kubectl` reaches the cluster. It checks the pods, the databases, the volumes, the ingress and the address people open, then prints what OneUptime says is wrong with itself, each with its fix and a link to its guide:

```bash
bash diagnose.sh
```

The Admin Dashboard lists the same findings at the top of **OneUptime Health**, and [OneUptime Health](/docs/self-hosted/oneuptime-health) explains each one, with the commands that confirm and fix it. `helm test my-oneuptime --logs` asks OneUptime for them from inside the cluster, with nothing to download.

To see the errors each of OneUptime's pods logged in the last hour too, each line with its pod and its time, add `--logs`. `--since` reads further back, and `--component` reads one component's pods, such as nginx's:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

It reads every replica and every container, init containers too, and for a container that restarted, the run before the restart, whose log says why it stopped. Each component shows its last 10 errors and how many there were. Without the script, `kubectl` reads the same logs, as every pod of OneUptime carries the label `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

With a label, `kubectl logs` reads only the last 10 lines of each log unless `--tail=-1` says otherwise, and stops at the first pod still starting unless `--ignore-errors` says otherwise.

### What the chart warns about

`helm install` and `helm upgrade` end with the chart's warnings about your values: incoming email that is refused, settings that no longer reach the cache, a second way in around your ingress controller, autoscaling that cannot work, and more. They scroll away in a CI log, and Argo CD and Flux never show them. The chart also renders them into the ConfigMap `<release>-chart-findings`, which the app pods mount: **OneUptime Health** lists each warning with its fix, and `diagnose.sh` prints them before anything else.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

Change the value each warning names in your Helm values and run `helm upgrade`, or sync the application in Argo CD: a warning is gone once the chart renders without it. When **OneUptime Health** says it could not read them, run `helm upgrade` or sync again, so the chart writes the ConfigMap again.

### Pods are not ready

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** no node has the CPU or memory the pod asks for, or its volume claim is not bound. `kubectl describe pod` says which.
- **Running, but not ready:** as it starts, each pod of the app, the workers, the telemetry writer and ingest waits until PostgreSQL, Valkey and ClickHouse answer, so Kubernetes does not restart it. Its log says which one it waits for and why, such as a password the database refuses. Fix what the line names in your Helm values, then run `helm upgrade`. After an upgrade, the new pods also wait for the release's migrations: see [The migrate Job failed](#the-migrate-job-failed).
- **CrashLoopBackOff:** the log of the run before the last restart says why it stopped, and `diagnose.sh` names the container, how its last run ended and the first error line of that run's log. `OOMKilled` in `kubectl describe pod` means it needs more memory: raise `resources.limits.memory` in its section of your Helm values, then run `helm upgrade`.
- **ImagePullBackOff:** the cluster cannot pull the image. Check that its nodes reach the registry.

What the app's pods wait for, in their log:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### The migrate Job failed

With the chart's default `migrate.hook: false`, `helm upgrade` returns at once: the migrate Job applies the new release's database migrations in the background, and the new pods wait for them, not ready, while the old pods keep serving. With `migrate.hook: true`, `helm upgrade` waits for the Job, and fails when it fails. `diagnose.sh` says when the Job failed, with the end of its log, or has run for more than 15 minutes. Read its log:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

Fix what the log names, then run the migrations again, as [Run the migrations again](/docs/installation/upgrading#run-the-migrations-again) shows.

### The address does not open, or its certificate is not trusted

`diagnose.sh` asks the address people open, from inside the cluster and from your computer, and says what it found. Then look at what stands in front of OneUptime:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

With your own ingress controller (`ingress.enabled`), check that the Ingress has an address and that its host is your `host`. With cert-manager, `kubectl describe certificate` says why a certificate was not issued or renewed. [Turn on HTTPS](/docs/installation/self-hosting-guide#turn-on-https) covers each way.

### A volume is full

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Raise the volume's size in your Helm values, `postgresql.primary.persistence.size` or `clickhouse.persistence.size`, then run `helm upgrade`: the chart grows the claim in place when its storage class allows it. Automatic pruning, on the **ClickHouse** page of OneUptime Health, keeps ClickHouse's disk from filling.

### Background jobs do not run

The `app` pods run the background jobs, unless `worker.enabled` moves them to `my-oneuptime-worker` pods. While no pod takes a queue's jobs, paging and notifications wait:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[When no server works the queues](/docs/self-hosted/architecture#when-no-server-works-the-queues) says how to have them taken again.

### Live updates do not reach the browser

Pages update on their own through a WebSocket to `/realtime/socket`, or by long-polling where a WebSocket cannot open. The chart's gateway passes both on, and keeps each page's long-polling requests on one app pod. Behind your own ingress controller, check that:

- the Ingress points at the gateway, as it does unless you set `ingress.serviceName`;
- the controller passes the `Upgrade` and `Connection` headers on: ingress-nginx and Traefik do by default;
- the controller keeps a connection open for longer than a minute. With `ingress.className: nginx` the chart sets 300-second timeouts. For another controller, set its read and send timeouts above 60 seconds in `ingress.annotations`, then run `helm upgrade`.

The top of **OneUptime Health** tests live updates from your browser, and says what stopped them.

## Próximos passos

:::cards
- [Guia de auto-hospedagem](/docs/installation/self-hosting-guide): De um cluster vazio a um servidor que avisa você.
- [Atualização](/docs/installation/upgrading): Faça backup antes de cada atualização.
- [Backups](/docs/installation/backups): Os backups agendados da Enterprise Edition.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
