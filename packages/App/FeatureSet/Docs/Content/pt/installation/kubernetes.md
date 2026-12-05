# Kubernetes e Helm

Execute o OneUptime no seu próprio cluster Kubernetes com o chart do Helm. O seu servidor OneUptime serve esta página ele mesmo, por isso ela abre sem acesso à internet e descreve o chart da versão que você executa. Cada valor que o chart aceita está na documentação do próprio chart, no [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Instalar o chart](#instalar-o-chart): Um arquivo de valores e dois comandos.
- [Fazer backup dos seus dados](#fazer-backup-dos-seus-dados): PostgreSQL e ClickHouse, num armazenamento fora do cluster.
- [Guardar as suas chaves](#guardar-as-suas-chaves): Aquilo sem o qual os seus backups não podem ser lidos.
- [Troubleshooting](#troubleshooting): What diagnose.sh and the pods' logs say when something does not work.
:::

## Instalar o chart

Crie um `values.yaml` com o nome de domínio ou o endereço IP que as pessoas vão usar, sem `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
```

Depois instale o chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Funcionou quando** `kubectl get pods` mostra todos os pods `Running` e o endereço abre o OneUptime. O [Guia de auto-hospedagem](/docs/installation/self-hosting-guide) continua a partir daí: HTTPS, a conta de administração e o e-mail, os SMS e as chamadas.

To check it from inside the cluster, run `helm test my-oneuptime --logs`. It asks OneUptime what is wrong with itself, such as a database it cannot reach or a migration that failed, and prints each problem with its fix. The setup steps a new server still has open, such as email and HTTPS, are listed and do not fail it.

### Create the admin account

The first account on a new server becomes its master admin, and only the sign-up link that holds the server's setup token can create it. The chart keeps the token in the `my-oneuptime-secrets` Secret, and `helm install` prints the command that prints the link:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

To have OneUptime create the account as it starts, with no browser, put its password in a Secret and name it in `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Once the server has an account, neither is used, and you can delete that Secret. To have sign-up off from the first start, so that only people invited to a project can create an account, also set `disableSignup: true`. OneUptime reads it once, while the server is new: from then on, **Let people sign up** under **Settings > Authentication** in the Admin Dashboard decides.

### Check your installation

When something does not work, run `diagnose.sh` on a computer whose `kubectl` reaches the cluster. It checks a Helm install as the doctor checks Docker Compose: every pod and why one does not start, an upgrade that is stuck, PostgreSQL, ClickHouse and Valkey, what OneUptime says is wrong with itself, the address people open and its certificate, and the ingress. It only reads, and it ends with what it found, worst first, each with its fix. Every OneUptime serves the script of its own release:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

It finds the release and its namespace itself; name them with `--namespace` and `--release` when it cannot. While OneUptime does not answer, download the script from `https://oneuptime.com/install/diagnose`, the latest release's, which checks earlier releases too. It exits with `1` when something needs fixing, and with `2` when it could not run a check.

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

Com este agendamento, o backup do PostgreSQL é feito todos os dias às 03:00. O CloudNativePG não apaga os snapshots de volume antigos, por isso apague você mesmo os que já não precisa.

O OneUptime não vê os backups feitos fora dele. Quando os seus estiverem em execução, clique em **Este servidor tem backup** no item Backups da página **Configuração do servidor** do Admin Dashboard. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

## Guardar as suas chaves

O que o OneUptime cifra só pode ser lido com o `encryptionSecret` com que foi cifrado. Defina você mesmo `oneuptimeSecret` e `encryptionSecret` no `values.yaml`, para que nenhuma atualização os substitua, e guarde uma cópia com os seus backups, fora do cluster:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Troubleshooting

Start with [`diagnose.sh`](#check-your-installation): it names most problems, each with its fix. To see the errors each of OneUptime's pods logged in the last hour too, each line with its pod and its time, add `--logs`. `--since` reads further back, and `--component` reads one component's pods, such as nginx's:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

It reads every replica and every container, init containers too, and for a container that restarted, the run before the restart, whose log says why it stopped. Each component shows its last 10 errors and how many there were. Without the script, `kubectl` reads the same logs, as every pod of OneUptime carries the label `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

With a label, `kubectl logs` reads only the last 10 lines of each log unless `--tail=-1` says otherwise, and stops at the first pod still starting unless `--ignore-errors` says otherwise.

:::details A pod is not ready, and its log says what it waits for
As it starts, each pod of the app, the workers, the telemetry writer and ingest waits until PostgreSQL, Valkey and ClickHouse answer, so Kubernetes does not restart it. Its log says which one it waits for and why, such as a password the database refuses:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

Fix what the line names in `values.yaml`, then run `helm upgrade`.
:::

:::details A pod restarts again and again
`kubectl get pods` shows how often each pod restarted. The log of the run before the last restart says why it stopped:

```bash
kubectl logs <pod> --previous
```

`diagnose.sh` names a container in a crash loop, how its last run ended and the first error line of that run's log.
:::

:::details helm upgrade returned, but the new pods are not ready
With the chart's default `migrate.hook: false`, `helm upgrade` returns at once: the migrate Job applies the new release's database migrations in the background, and the new pods wait for them, not ready, while the old pods keep serving. `diagnose.sh` says when the Job failed, with the end of its log, or has run for more than 15 minutes.
:::

## Próximos passos

:::cards
- [Guia de auto-hospedagem](/docs/installation/self-hosting-guide): De um cluster vazio a um servidor que avisa você.
- [Atualização](/docs/installation/upgrading): Faça backup antes de cada atualização.
- [Backups](/docs/installation/backups): Os backups agendados da Enterprise Edition.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
