# Kubernetes e Helm

Esegui OneUptime sul tuo cluster Kubernetes con il chart Helm. Il tuo server OneUptime serve questa pagina da sé, quindi si apre anche senza accesso a internet e descrive il chart della versione che esegui. Ogni valore che il chart accetta è nella documentazione del chart, su [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Installare il chart](#installare-il-chart): Un file di valori e due comandi.
- [Fare il backup dei tuoi dati](#fare-il-backup-dei-tuoi-dati): PostgreSQL e ClickHouse, su uno storage fuori dal cluster.
- [Conservare le chiavi](#conservare-le-chiavi): Ciò senza cui i tuoi backup non si possono leggere.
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

OneUptime non vede i backup fatti fuori da OneUptime. Quando i tuoi sono attivi, fai clic su **Questo server ha i backup** nella voce Backup della pagina **Configurazione del server** dell'Admin Dashboard. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

## Conservare le chiavi

Ciò che OneUptime cifra si può leggere solo con l'`encryptionSecret` con cui è stato cifrato. Imposta tu `oneuptimeSecret` ed `encryptionSecret` in `values.yaml`, così che nessun aggiornamento li sostituisca, e tienine una copia con i tuoi backup, fuori dal cluster:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Passi successivi

:::cards
- [Guida al self-hosting](/docs/installation/self-hosting-guide): Da un cluster vuoto a un server che ti avvisa.
- [Aggiornamento](/docs/installation/upgrading): Fai un backup prima di ogni aggiornamento.
- [Backup](/docs/installation/backups): I backup pianificati dell'Enterprise Edition.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
