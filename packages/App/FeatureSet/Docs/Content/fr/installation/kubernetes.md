# Kubernetes et Helm

Faites tourner OneUptime sur votre propre cluster Kubernetes avec le chart Helm. Votre serveur OneUptime sert lui-même cette page : elle s'ouvre sans accès à Internet et décrit le chart de la version que vous utilisez. Chaque valeur que le chart accepte se trouve dans la documentation du chart, sur [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Installer le chart](#installer-le-chart): Un fichier de valeurs et deux commandes.
- [Sauvegarder vos données](#sauvegarder-vos-données): PostgreSQL et ClickHouse, vers un stockage hors du cluster.
- [Garder vos clés](#garder-vos-clés): Ce sans quoi vos sauvegardes sont illisibles.
- [Surveiller OneUptime depuis l'extérieur](#surveiller-oneuptime-depuis-lextérieur): Savoir quand il s'arrête, depuis un autre endroit.
:::

## Installer le chart

Créez un `values.yaml` avec le nom de domaine ou l'adresse IP que l'on utilisera, sans `http://` :

```yaml title="values.yaml"
host: oneuptime.example.com
```

Installez ensuite le chart :

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Cela a fonctionné quand** `kubectl get pods` montre chaque pod `Running` et que l'adresse ouvre OneUptime. Le [Guide de l'auto-hébergement](/docs/installation/self-hosting-guide) continue à partir de là : HTTPS, le compte d'administration, puis l'e-mail, les SMS et les appels.

Pour le vérifier depuis l'intérieur du cluster, lancez `helm test my-oneuptime --logs`. Il demande à OneUptime ce qui ne va pas chez lui, comme une base de données qu'il ne peut pas joindre ou une migration qui a échoué, et affiche chaque problème avec sa solution. Les étapes de configuration qu'un nouveau serveur n'a pas encore faites, comme l'e-mail et HTTPS, sont listées et ne le font pas échouer.

### Créer le compte d'administration

Le premier compte d'un nouveau serveur en devient l'administrateur principal, et seul le lien d'inscription qui contient le jeton de configuration du serveur peut le créer. Le chart garde le jeton dans le Secret `my-oneuptime-secrets`, et `helm install` affiche la commande qui affiche le lien :

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Pour que OneUptime crée le compte au démarrage, sans navigateur, mettez son mot de passe dans un Secret et nommez celui-ci dans `values.yaml` :

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Une fois que le serveur a un compte, ni l'un ni l'autre ne sert plus, et vous pouvez supprimer ce Secret. Pour que les inscriptions soient fermées dès le premier démarrage, et que seules les personnes invitées dans un projet puissent créer un compte, définissez aussi `disableSignup: true`. OneUptime ne le lit qu'une fois, tant que le serveur est neuf : ensuite, c'est **Autoriser les inscriptions** sous **Paramètres > Authentification** dans l'Admin Dashboard qui décide.

## Sauvegarder vos données

OneUptime garde ses données sur les volumes persistants du cluster : PostgreSQL contient vos projets, moniteurs, incidents, pages de statut et utilisateurs, et ClickHouse vos logs, traces et métriques. Sauvegardez les deux vers un stockage hors du cluster, de l'une de ces façons :

- **Les sauvegardes planifiées de l'Enterprise Edition.** Configurez-les dans l'Admin Dashboard sous **Paramètres > Sauvegardes**. Voir [Sauvegardes](/docs/installation/backups).
- **Les sauvegardes des volumes persistants par votre fournisseur cloud**, comme des instantanés planifiés des disques de PostgreSQL et de ClickHouse.
- **Les sauvegardes par instantané de volume de CloudNativePG**, quand PostgreSQL tourne sur l'opérateur CloudNativePG. Activez-les dans `values.yaml`, puis appliquez la modification :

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

Ce planning sauvegarde PostgreSQL chaque jour à 03:00. CloudNativePG ne supprime pas les anciens instantanés de volume : supprimez vous-même ceux dont vous n'avez plus besoin.

### Informer OneUptime de vos sauvegardes

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

L'élément Sauvegardes de la page **Configuration du serveur** de l'Admin Dashboard montre alors quand la dernière sauvegarde s'est terminée. Il le dit quand la dernière a échoué, et il montre vos sauvegardes comme périmées quand aucune ne s'est terminée depuis 7 jours.

Avec les sauvegardes de CloudNativePG activées, le chart en informe OneUptime pour vous : toutes les heures, un petit CronJob indique comment s'est passée la plus récente. Pour désactiver cela, définissez `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false`.

Avec Velero, ajoutez un hook post-sauvegarde à votre Schedule. Velero l'exécute dans le pod app de OneUptime, qui a la clé du cluster, après avoir sauvegardé ce pod. Il dit à OneUptime qu'une sauvegarde a eu lieu, mais pas si chaque partie a fonctionné :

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

## Garder vos clés

Ce que OneUptime chiffre ne peut être lu qu'avec l'`encryptionSecret` qui a servi à le chiffrer. Définissez vous-même `oneuptimeSecret` et `encryptionSecret` dans `values.yaml`, pour qu'aucune mise à niveau ne les remplace, et gardez-en une copie avec vos sauvegardes, hors du cluster :

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Surveiller OneUptime depuis l'extérieur

OneUptime prévient ses administrateurs principaux quand son e-mail, ses sondes ou ses bases de données tombent en panne, mais il les prévient depuis l'intérieur. Quand le cluster, PostgreSQL, Valkey ou les pods de worker s'arrêtent, rien à l'intérieur ne peut prévenir qui que ce soit. Surveillez-le donc aussi depuis ailleurs : depuis OneUptime Cloud, depuis un second OneUptime ou depuis n'importe quel service de disponibilité.

Envoyez un heartbeat : une requête que OneUptime envoie chaque minute tant qu'il va bien, c'est-à-dire tant que PostgreSQL, ClickHouse et Valkey répondent et qu'un serveur prend ses tâches de fond. Sur OneUptime Cloud ou un autre OneUptime, [créez un moniteur de requêtes entrantes](/docs/monitor/incoming-request-monitor#créer-un-moniteur-de-requêtes-entrantes) qui passe hors ligne quand aucune requête n'arrive, comme dans [Alerter quand les pings s'arrêtent](/docs/monitor/incoming-request-monitor#marquer-hors-ligne-sil-ny-a-pas-de-heartbeat-en-10-minutes-un-interrupteur-de-lhomme-mort). Mettez son URL de heartbeat dans `values.yaml`, puis appliquez la modification :

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Chaque requête est un POST de la version de OneUptime, et rien d'autre. Le haut de **Santé OneUptime** dans l'Admin Dashboard montre quand la dernière a été envoyée et ce que l'URL a répondu.

Pointez aussi un moniteur HTTP sur `https://<host>/status/health`. Il répond `200` tant que rien sur **Santé OneUptime** n'est à corriger, et `503` tant que quelque chose l'est, ou tant que OneUptime ne peut pas le dire. Il ne demande aucune connexion, donc il n'en dit pas plus que `ok`, `degraded` ou `unknown`. `/status/database`, `/status/global-cache` et `/status/analytics-database` répondent `200` tant que PostgreSQL, Valkey et ClickHouse répondent.

## Étapes suivantes

:::cards
- [Guide de l'auto-hébergement](/docs/installation/self-hosting-guide): D'un cluster vide à un serveur qui vous alerte.
- [Mise à niveau](/docs/installation/upgrading): Sauvegarder avant chaque mise à niveau.
- [Sauvegardes](/docs/installation/backups): Les sauvegardes planifiées de l'Enterprise Edition.
:::
