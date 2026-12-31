# Kubernetes et Helm

Faites tourner OneUptime sur votre propre cluster Kubernetes avec le chart Helm. Votre serveur OneUptime sert lui-même cette page : elle s'ouvre sans accès à Internet et décrit le chart de la version que vous utilisez. Chaque valeur que le chart accepte se trouve dans la documentation du chart, sur [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Installer le chart](#installer-le-chart): Un fichier de valeurs et deux commandes.
- [Sauvegarder vos données](#sauvegarder-vos-données): PostgreSQL et ClickHouse, vers un stockage hors du cluster.
- [Garder vos clés](#garder-vos-clés): Ce sans quoi vos sauvegardes sont illisibles.
- [Surveiller OneUptime de l'extérieur](#surveiller-oneuptime-de-lextérieur): Être prévenu quand il s'arrête, depuis un autre endroit.
- [Dépannage](#dépannage): diagnose.sh, les journaux des pods, Santé OneUptime, et ce qu'il faut vérifier d'abord.
:::

## Installer le chart

Créez un `values.yaml` avec le nom de domaine ou l'adresse IP que l'on utilisera, sans `http://`, et la taille à faire tourner :

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` dimensionne chaque pod et chaque volume. `small` fait tourner un pod de chaque service, pour une équipe ou un essai. `medium` en fait tourner deux de chaque, avec mise à l'échelle automatique, pour la production. Avec `scale: auto`, le chart choisit entre les deux d'après les nœuds de votre cluster. [Dimensionnement et planification de la capacité](/docs/installation/sizing) indique combien de télémétrie chacun conserve. Sans `scale`, chaque service fait tourner un pod avec peu de CPU et de mémoire, et les notes d'installation disent ce que cela laisse de côté. Ou laissez un script lire votre cluster et écrire `values.yaml` pour vous : voir [Ou laissez configure.sh l'écrire](#ou-laissez-configuresh-lécrire).

Installez ensuite le chart :

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Cela a fonctionné quand** `kubectl get pods` montre chaque pod `Running` et que l'adresse ouvre OneUptime. Le [Guide de l'auto-hébergement](/docs/installation/self-hosting-guide) continue à partir de là : HTTPS, le compte d'administration, puis l'e-mail, les SMS et les appels.

Pour le vérifier depuis l'intérieur du cluster, exécutez `helm test my-oneuptime --logs`. Il demande à OneUptime ce qui ne va pas chez lui, comme une base de données qu'il ne peut pas joindre ou une migration qui a échoué, et affiche chaque problème avec sa correction. Les étapes de configuration qu'un nouveau serveur a encore ouvertes, comme l'e-mail et HTTPS, sont listées et ne le font pas échouer.

### Ou laissez configure.sh l'écrire

`configure.sh` lit votre cluster, pose les mêmes questions que l'installeur Docker Compose et écrit un `values.yaml` commenté pour le chart :

```bash
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

Il demande l'adresse que les utilisateurs ouvriront ; comment ils joignent OneUptime (le répartiteur de charge du chart, votre contrôleur d'ingress, votre Gateway ou un port sur chaque nœud) ; où HTTPS se termine (sur la passerelle du chart avec un certificat Let's Encrypt, sur votre contrôleur d'ingress, votre Gateway ou votre proxy, ou nulle part) ; la taille ; vos propres bases de données, s'il y en a ; et si un outil GitOps installe le chart. Chaque question propose la réponse adaptée au cluster lu.

Il lit le cluster du contexte courant de `kubectl` avec `kubectl get`, sans rien y modifier :

- les nœuds, pour voir sur quel cloud ils tournent et ce que `scale: auto` choisirait d'après eux ;
- si un Service de type `LoadBalancer` obtient une adresse ici : les répartiteurs de charge d'un cloud, MetalLB ou Cilium ;
- les classes d'ingress, les Gateways et les ClusterIssuers de cert-manager ;
- les StorageClasses : lorsqu'aucune n'est par défaut, il le dit et propose celles qui existent ;
- le niveau de Pod Security de l'espace de noms, et si le cluster est OpenShift ou GKE Autopilot ;
- si KEDA ou CloudNativePG tourne déjà sur le cluster ;
- vers quoi l'adresse se résout.

Les valeurs qu'il écrit indiquent en un seul mot chacune comment les utilisateurs joignent OneUptime et où TLS se termine, `exposure` et `tls`, avec un commentaire sur chaque réglage. Il les vérifie auprès du chart avec `helm template`, puis affiche la commande `helm upgrade --install` qui installe OneUptime avec elles. Il ne demande aucun mot de passe et n'en écrit aucun dans un fichier. Vos propres bases de données, ainsi qu'un outil GitOps qui rend le chart avec `helm template`, ont besoin de Secrets ; pour eux, il écrit `oneuptime-secrets.sh`, les commandes `kubectl create secret` à exécuter une fois avant la première installation.

Pour l'exécuter sans questions, en CI par exemple, définissez `ONEUPTIME_HOST` et toute autre réponse dans une variable ; `bash configure.sh --help` les liste :

```bash
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

Il nécessite `kubectl` et `helm`, ainsi que bash 3.2 ou plus récent, le `/bin/bash` de macOS. Sans cluster joignable, il écrit les valeurs à partir de vos seules réponses.

### Créer le compte administrateur

Le premier compte d'un nouveau serveur devient son administrateur principal, et seul le lien d'inscription qui contient le jeton de configuration du serveur peut le créer. Le chart garde ce jeton dans le Secret `my-oneuptime-secrets`, et `helm install` affiche la commande qui affiche le lien :

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Pour que OneUptime crée le compte à son démarrage, sans navigateur, placez son mot de passe dans un Secret et nommez-le dans `values.yaml` :

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Dès que le serveur a un compte, ni l'un ni l'autre ne sert plus, et vous pouvez supprimer ce Secret. Pour que les inscriptions soient fermées dès le premier démarrage, et que seules les personnes invitées dans un projet puissent créer un compte, définissez aussi `disableSignup: true`. OneUptime ne le lit qu'une fois, tant que le serveur est neuf : ensuite, c'est **Autoriser les inscriptions**, sous **Paramètres > Authentification** dans l'Admin Dashboard, qui décide.

### Vérifier votre installation

Quand quelque chose ne fonctionne pas, exécutez `diagnose.sh` sur un ordinateur dont le `kubectl` joint le cluster. Il vérifie une installation Helm comme le doctor vérifie Docker Compose : chaque pod et pourquoi l'un d'eux ne démarre pas, une mise à niveau bloquée, PostgreSQL, ClickHouse et Valkey, ce que OneUptime dit qui ne va pas chez lui, l'adresse que l'on ouvre et son certificat, et l'ingress. Il ne fait que lire, et il termine par ce qu'il a trouvé, le plus grave d'abord, chaque point avec sa correction. Chaque OneUptime sert le script de sa propre version :

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Il trouve lui-même la release Helm et son namespace ; nommez-les avec `--namespace` et `--release` quand il n'y arrive pas. Tant que OneUptime ne répond pas, téléchargez le script depuis `https://oneuptime.com/install/diagnose`, celui de la dernière version, qui vérifie aussi les versions antérieures. Il se termine avec `1` quand quelque chose est à corriger, et avec `2` quand il n'a pas pu effectuer une vérification.

### Vérifier sans bash

Sur un ordinateur sans bash, Windows compris, la [CLI OneUptime](/docs/cli/index) vérifie la release avec `kubectl` seul :

```bash
oneuptime doctor --kubernetes
```

Elle trouve la release et son namespace comme le fait `diagnose.sh`, et accepte `--namespace`, `--release`, `--context`, `--logs` et `--json` comme lui. Elle vérifie ce qui casse en premier, avec les identifiants que `diagnose.sh` donne à ses constats et les mêmes codes de sortie : chaque pod et pourquoi l'un d'eux ne démarre pas, les nœuds, le Job migrate d'une mise à niveau, les volumes, l'autoscaling, ce que le chart a trouvé dans vos valeurs, ce que OneUptime dit qui ne va pas chez lui, et l'adresse que l'on ouvre, depuis votre ordinateur. `diagnose.sh` vérifie en plus les bases de données depuis l'intérieur de leurs pods, l'utilisation des ressources et l'ingress, et écrit le paquet de support.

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

Ce planning sauvegarde PostgreSQL chaque jour à 03:00. CloudNativePG ne supprime pas les anciens instantanés de volume : supprimez vous-même ceux dont vous n'avez plus besoin. [Reprise après sinistre](/docs/installation/disaster-recovery) indique ce que chaque méthode peut perdre, et comment répéter une restauration.

### Informer OneUptime de vos sauvegardes

OneUptime ne voit vos instantanés que s'ils le lui disent. Faites exécuter cette commande par votre outil de sauvegarde à la fin de chaque sauvegarde, avec `failed` à la place de `succeeded` pour une sauvegarde qui a échoué :

```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
```

La commande s'exécute dans le pod app de OneUptime, qui détient la clé du cluster, et indique à OneUptime qu'une sauvegarde vient de se terminer. Exécutez-la partout où `kubectl` atteint votre cluster.

La commande peut aussi indiquer la taille de la sauvegarde, avec `--size-bytes`, et quand elle s'est terminée, avec `--finished-at`, par exemple `--finished-at 2026-12-04T03:00:00Z`. Sans `--finished-at`, OneUptime retient l'heure à laquelle la commande s'exécute.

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
                  - /usr/local/bin/oneuptime
                  - backup-check-in
                  - succeeded
                onError: Continue
```

Avec tout autre outil, terminez le script qui exécute vos sauvegardes par la commande, pour qu'une sauvegarde échouée le signale aussi :

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"
```

Si vos sauvegardes ne peuvent pas exécuter la commande, cliquez plutôt sur **Ce serveur est sauvegardé** dans l'élément Sauvegardes, et OneUptime vous croit sur parole.

## Garder vos clés

Ce que OneUptime chiffre ne peut être lu qu'avec l'`encryptionSecret` qui a servi à le chiffrer. Définissez vous-même `oneuptimeSecret` et `encryptionSecret` dans `values.yaml`, pour qu'aucune mise à niveau ne les remplace, et gardez-en une copie avec vos sauvegardes, hors du cluster :

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Surveiller OneUptime de l'extérieur

OneUptime prévient ses administrateurs principaux quand son e-mail, ses sondes ou ses bases de données tombent en panne, mais il les prévient de l'intérieur. Quand le cluster, PostgreSQL, Valkey ou les pods des workers s'arrêtent, rien à l'intérieur ne peut prévenir qui que ce soit. Surveillez-le donc aussi depuis un autre endroit : depuis OneUptime Cloud, depuis un second OneUptime, ou depuis n'importe quel service de surveillance de disponibilité.

Envoyez un heartbeat : une requête que OneUptime envoie chaque minute tant qu'il va bien, c'est-à-dire tant que PostgreSQL, ClickHouse et Valkey répondent et qu'un serveur prend ses tâches en arrière-plan. Sur OneUptime Cloud ou un autre OneUptime, [créez un moniteur Requête entrante](/docs/monitor/incoming-request-monitor#créer-un-moniteur-de-requêtes-entrantes) qui passe hors ligne quand aucune requête n'arrive, comme dans [Alerter quand les appels cessent](/docs/monitor/incoming-request-monitor#marquer-hors-ligne-sil-ny-a-pas-de-heartbeat-en-10-minutes-un-interrupteur-de-lhomme-mort). Placez son URL de heartbeat dans `values.yaml`, puis appliquez la modification :

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Chaque requête est un POST de la version de OneUptime, et rien d'autre. Le haut de **Santé OneUptime** dans l'Admin Dashboard indique quand la dernière a été envoyée et ce que l'URL a répondu.

Si le projet du moniteur [exige un secret à chaque requête](/docs/monitor/incoming-request-monitor#exiger-un-secret-à-chaque-requête), ou si un autre service demande un jeton bearer, définissez aussi ce secret. Chaque requête le porte alors, sous la forme `Authorization: Bearer`, et aucune autre adresse ne le reçoit :

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  heartbeatSecret: YOUR_SECRET
```

Sans secret, ou avec un mauvais, un tel projet répond `401`, et **Santé OneUptime** l'indique.

L'URL contient la clé du moniteur : le chart la garde donc dans un Secret, comme le secret, et les pods de OneUptime y lisent les deux. Pour utiliser plutôt un Secret à vous, mettez-y l'URL sous la clé `heartbeatUrl` et le secret, s'il y en a un, sous `heartbeatSecret`. Nommez ensuite seulement ce Secret :

```yaml title="values.yaml"
selfMonitoring:
  existingSecret:
    name: oneuptime-heartbeat
```

Pointez aussi un moniteur HTTP sur `https://<host>/status/health`. Il répond `200` tant que rien n'est à corriger dans **Santé OneUptime**, et `503` dès que quelque chose l'est, ou tant que OneUptime ne peut pas le dire. Il ne demande aucune connexion : il n'en dit donc pas plus que `ok`, `degraded` ou `unknown`. `/status/database`, `/status/global-cache` et `/status/analytics-database` répondent `200` tant que PostgreSQL, Valkey et ClickHouse répondent.

## Dépannage

Commencez par [`diagnose.sh`](#vérifier-votre-installation), sur un ordinateur dont le `kubectl` joint le cluster. Il vérifie les pods, les bases de données, les volumes, l'ingress et l'adresse que l'on ouvre, puis affiche ce que OneUptime dit qui ne va pas chez lui, chaque point avec sa correction et un lien vers son guide :

```bash
bash diagnose.sh
```

L'Admin Dashboard liste les mêmes constats en haut de **Santé OneUptime**, et [Santé OneUptime](/docs/self-hosted/oneuptime-health) explique chacun d'eux, avec les commandes qui le confirment et le corrigent. `helm test my-oneuptime --logs` les demande à OneUptime depuis l'intérieur du cluster, sans rien télécharger.

Pour voir aussi les erreurs que chacun des pods de OneUptime a journalisées dans la dernière heure, chaque ligne avec son pod et son heure, ajoutez `--logs`. `--since` remonte plus loin, et `--component` lit les pods d'un seul composant, comme ceux de nginx :

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

Il lit chaque réplica et chaque conteneur, conteneurs d'initialisation compris, et pour un conteneur qui a redémarré, l'exécution d'avant le redémarrage, dont le journal dit pourquoi il s'est arrêté. Chaque composant montre ses 10 dernières erreurs et combien il y en a eu. Sans le script, `kubectl` lit les mêmes journaux, car chaque pod de OneUptime porte le label `appname=oneuptime` :

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

Avec un label, `kubectl logs` ne lit que les 10 dernières lignes de chaque journal, sauf si `--tail=-1` dit autre chose, et s'arrête au premier pod encore en démarrage, sauf si `--ignore-errors` dit autre chose.

### Ce dont le chart avertit

`helm install` et `helm upgrade` se terminent par les avertissements du chart sur vos valeurs : un e-mail entrant refusé, des réglages qui n'atteignent plus le cache, une seconde entrée qui contourne votre contrôleur d'ingress, une mise à l'échelle automatique qui ne peut pas fonctionner, et d'autres. Ils défilent et disparaissent dans un journal de CI, et Argo CD et Flux ne les montrent jamais. Le chart les écrit aussi dans la ConfigMap `<release>-chart-findings`, que les pods de l'application montent : **Santé OneUptime** liste chaque avertissement avec sa correction, et `diagnose.sh` les affiche avant toute autre chose.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

Changez dans vos valeurs Helm la valeur que nomme chaque avertissement et exécutez `helm upgrade`, ou synchronisez l'application dans Argo CD : un avertissement disparaît dès que le chart se génère sans lui. Quand **Santé OneUptime** indique qu'il n'a pas pu les lire, exécutez de nouveau `helm upgrade` ou synchronisez de nouveau, pour que le chart réécrive la ConfigMap.

### Les pods ne sont pas prêts

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending :** aucun nœud n'a le CPU ou la mémoire que demande le pod, ou sa demande de volume n'est pas liée. `kubectl describe pod` dit lequel.
- **Running, mais pas prêt :** à son démarrage, chaque pod de l'application, des workers, du telemetry writer et de l'ingestion attend que PostgreSQL réponde, pour que Kubernetes ne le redémarre pas. Son journal dit pourquoi il attend, comme un mot de passe que la base de données refuse. Corrigez dans vos valeurs Helm ce que nomme la ligne, puis exécutez `helm upgrade`. Aucun pod n'attend ClickHouse ni Valkey : quand l'un d'eux ne répond pas, le journal du pod et **OneUptime Health** le disent. Après une mise à niveau, les nouveaux pods attendent aussi les migrations de la version : voir [Le Job migrate a échoué](#le-job-migrate-a-échoué).
- **CrashLoopBackOff :** le journal de l'exécution d'avant le dernier redémarrage dit pourquoi il s'est arrêté, et `diagnose.sh` nomme le conteneur, comment sa dernière exécution s'est terminée et la première ligne d'erreur du journal de cette exécution. `OOMKilled` dans `kubectl describe pod` signifie qu'il lui faut plus de mémoire : augmentez `resources.limits.memory` dans sa section de vos valeurs Helm, puis exécutez `helm upgrade`.
- **ImagePullBackOff :** le cluster ne peut pas tirer l'image. Vérifiez que ses nœuds joignent le registre.

Ce qu'attendent les pods de l'application, dans leur journal :

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### Le Job migrate a échoué

Avec la valeur par défaut du chart, `migrate.hook: false`, `helm upgrade` rend la main aussitôt : le Job migrate applique en arrière-plan les migrations de base de données de la nouvelle version, et les nouveaux pods les attendent, pas prêts, pendant que les anciens pods continuent de servir. Avec `migrate.hook: true`, `helm upgrade` attend le Job, et échoue quand il échoue. `diagnose.sh` indique quand le Job a échoué, avec la fin de son journal, ou tourne depuis plus de 15 minutes. Lisez son journal :

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

Corrigez ce que nomme le journal, puis relancez les migrations, comme le montre [Relancer les migrations](/docs/installation/upgrading#relancer-les-migrations).

### L'adresse ne s'ouvre pas, ou son certificat n'est pas reconnu

`diagnose.sh` interroge l'adresse que l'on ouvre, depuis l'intérieur du cluster et depuis votre ordinateur, et dit ce qu'il a trouvé. Regardez ensuite ce qui se trouve devant OneUptime :

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

Avec votre propre contrôleur d'ingress (`ingress.enabled`), vérifiez que l'Ingress a une adresse et que son hôte est votre `host`. Avec cert-manager, `kubectl describe certificate` dit pourquoi un certificat n'a pas été émis ou renouvelé. [Activer HTTPS](/docs/installation/self-hosting-guide#activer-https) couvre chaque méthode.

### Un volume est plein

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Augmentez la taille du volume dans vos valeurs Helm, `postgresql.primary.persistence.size` ou `clickhouse.persistence.size`, puis exécutez `helm upgrade` : le chart agrandit la demande de volume sur place quand sa classe de stockage le permet. L'élagage automatique, sur la page **ClickHouse** de Santé OneUptime, empêche le disque de ClickHouse de se remplir.

### Les tâches en arrière-plan ne s'exécutent pas

Les pods `app` exécutent les tâches en arrière-plan, sauf si `worker.enabled` les déplace vers des pods `my-oneuptime-worker`. Tant qu'aucun pod ne prend les tâches d'une file d'attente, les alertes d'astreinte et les notifications attendent :

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[Quand aucun serveur ne traite les files d'attente](/docs/self-hosted/architecture#quand-aucun-serveur-ne-traite-les-files-dattente) dit comment les faire reprendre.

### Les mises à jour en direct n'atteignent pas le navigateur

Les pages se mettent à jour d'elles-mêmes par un WebSocket vers `/realtime/socket`, ou par long-polling là où un WebSocket ne peut pas s'ouvrir. La passerelle du chart transmet les deux, et garde les requêtes de long-polling de chaque page sur un même pod de l'application. Derrière votre propre contrôleur d'ingress, vérifiez que :

- l'Ingress pointe vers la passerelle, ce qu'il fait sauf si vous définissez `ingress.serviceName` ;
- le contrôleur transmet les en-têtes `Upgrade` et `Connection` : ingress-nginx et Traefik le font par défaut ;
- le contrôleur garde une connexion ouverte plus d'une minute. Avec `ingress.className: nginx`, le chart définit des délais de 300 secondes. Pour un autre contrôleur, réglez ses délais de lecture et d'envoi au-delà de 60 secondes dans `ingress.annotations`, puis exécutez `helm upgrade`.

Le haut de **Santé OneUptime** teste les mises à jour en direct depuis votre navigateur, et dit ce qui les a arrêtées.

## Étapes suivantes

:::cards
- [Guide de l'auto-hébergement](/docs/installation/self-hosting-guide): D'un cluster vide à un serveur qui vous alerte.
- [Mise à niveau](/docs/installation/upgrading): Sauvegarder avant chaque mise à niveau.
- [Sauvegardes](/docs/installation/backups): Les sauvegardes planifiées de l'Enterprise Edition.
- [Déplacer OneUptime](/docs/installation/move): Depuis Docker Compose ou un autre cluster, avec vos données et vos clés.
:::
