# Secrets

Un OneUptime auto-hébergé garde ses identifiants stockés chiffrés avec une seule clé, `ENCRYPTION_SECRET`. Gardez-en une copie avec vos sauvegardes : une sauvegarde restaurée sans elle lit chaque identifiant qu'elle contient comme vide. Cette page liste chaque secret d'une installation, ce qu'il protège, ce que casse son changement, et comment le changer.

:::cards
- [ENCRYPTION_SECRET](#encryption_secret): Ce qu'il protège, et où il est défini.
- [Comment OneUptime le vérifie](#comment-oneuptime-le-vérifie): Un texte connu dans la base de données, lu à chaque démarrage.
- [Quand il ne correspond pas](#quand-encryption_secret-ne-correspond-pas-à-la-base-de-données): Remettez-le à la valeur avec laquelle les données ont été écrites.
- [Renouveler ENCRYPTION_SECRET](#renouveler-encryption_secret): Une commande sur Docker Compose, un Job sur Kubernetes.
- [Les autres secrets](#les-autres-secrets): La clé du cluster, les clés des sondes et des agents Runbook, les mots de passe des magasins de données, les clés VAPID et Let's Encrypt.
:::

## ENCRYPTION_SECRET

`ENCRYPTION_SECRET` chiffre chaque identifiant que OneUptime stocke : les paramètres SMTP, Twilio et de fournisseur d'e-mail du serveur, les secrets client de l'authentification unique, les secrets des moniteurs, les variables des flux de travail, les jetons des intégrations et les clés privées des certificats que OneUptime obtient de Let's Encrypt. C'est aussi la clé de chaque hachage de mot de passe, et du hachage par lequel chaque clé d'API, de sonde, d'agent Runbook, d'agent et d'ingestion est recherchée.

| Installation | Où il est défini |
| --- | --- |
| Docker Compose | `ENCRYPTION_SECRET` dans `config.env`. `npm start` lui donne une valeur aléatoire sur une nouvelle installation. |
| Kubernetes | `encryptionSecret` dans vos valeurs Helm, ou la clé `encryption-secret` du Secret `<release>-secrets` que crée le chart, ou `externalSecrets.encryptionSecret` pour un Secret à vous. |

Ne le changez jamais en modifiant seulement sa valeur sur une installation qui stocke des identifiants : chacun d'eux se lirait alors comme vide. [Renouvelez-le](#renouveler-encryption_secret) plutôt.

## Comment OneUptime le vérifie

La base de données garde un texte connu, chiffré avec `ENCRYPTION_SECRET` au premier démarrage de OneUptime. Chaque démarrage le lit, avec un seul déchiffrement :

- **Il se déchiffre** : rien à signaler.
- **Il ne se déchiffre pas** : OneUptime ne démarre pas, donc rien n'est écrit avec la mauvaise clé. Son journal dit pourquoi, sur une ligne, à tout `LOG_LEVEL` sauf `OFF`, tout comme `npm run doctor` et `diagnose.sh`.

Une installation qui a exécuté une version antérieure à cette vérification n'a pas encore de texte connu. Son premier démarrage lit plutôt un échantillon des identifiants qu'elle stocke, et n'écrit le texte connu que lorsque chacun d'eux se déchiffre avec `ENCRYPTION_SECRET`. Sinon, la page **Santé OneUptime** du tableau de bord admin et le journal indiquent que `ENCRYPTION_SECRET` n'est pas la clé, et OneUptime démarre quand même.

`npm run restore` vérifie une sauvegarde de la même façon avant de changer quoi que ce soit, et la restauration de l'édition Enterprise vous demande de cocher une case avant de restaurer une sauvegarde faite avec un autre `ENCRYPTION_SECRET`.

## Quand ENCRYPTION_SECRET ne correspond pas à la base de données

OneUptime indique :

> ENCRYPTION_SECRET n'est pas la clé avec laquelle cette base de données a été chiffrée : les identifiants stockés se lisent comme vides, les connexions par mot de passe échouent, et les clés d'API, les clés de sonde et les clés d'ingestion ne correspondent pas.

Cela arrive quand `ENCRYPTION_SECRET` a changé après l'écriture des données : un déménagement vers un nouveau serveur avec un nouveau `config.env`, une sauvegarde restaurée sur une autre installation, une réinstallation Helm qui a créé un nouveau Secret `<release>-secrets`, ou une faute de frappe.

:::steps
### Trouver la valeur avec laquelle les données ont été écrites

Cherchez dans votre sauvegarde de `config.env`, dans votre coffre de secrets, ou dans le Secret de la release qui a écrit les données :

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

Sur le [démarrage rapide autonome](/docs/installation/docker-compose#démarrage-rapide-autonome-sans-clonage-sans-nodejs), cherchez dans votre sauvegarde de son `.env`, s'il définissait `ENCRYPTION_SECRET`, ou dans `oneuptime-secrets.tar`, [sa sauvegarde](/docs/installation/docker-compose#sauvegarder-le-démarrage-rapide) du volume `server-secrets`, où le démarrage rapide garde la clé. Cette commande l'affiche depuis la sauvegarde :

```bash
tar -x -O -f oneuptime-secrets.tar oneuptime-secrets/ENCRYPTION_SECRET
```

### Remettre ENCRYPTION_SECRET à cette valeur

Avec Docker Compose, mettez-la dans `config.env` et exécutez `npm start`. Avec Kubernetes, réglez `encryptionSecret` (ou le Secret que vous donnez au chart) sur cette valeur et exécutez `helm upgrade`. Quand `ENCRYPTION_SECRET_FILE` nomme un fichier, OneUptime lit la clé dans ce fichier à la place, et seulement à son démarrage : mettez la valeur dans ce fichier, ou dans le coffre de secrets d'où il vient, puis redémarrez OneUptime (`npm start`, ou `kubectl rollout restart deployment -n <namespace>`).

Sur le démarrage rapide autonome, mettez-la dans `ENCRYPTION_SECRET` dans le `.env` à côté de `compose.quickstart.yml` et lancez `docker compose -f compose.quickstart.yml up -d --force-recreate app ingress` : son `init-secrets` l'écrit dans le volume `server-secrets` avant que OneUptime démarre.
:::

Sans cette valeur, les identifiants stockés ne peuvent pas être relus. Pour démarrer quand même OneUptime avec la clé qu'il a, définissez `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` : dans `config.env` avec Docker Compose, ou dans l'`extraEnv` du chart avec Kubernetes :

```yaml title="values.yaml"
extraEnv:
  - name: ALLOW_ENCRYPTION_SECRET_MISMATCH
    value: "true"
```

Sur le démarrage rapide autonome, définissez `ALLOW_ENCRYPTION_SECRET_MISMATCH=true` dans le `.env` à côté de `compose.quickstart.yml`, puis lancez `docker compose -f compose.quickstart.yml up -d`.

OneUptime démarre alors, indique à chaque démarrage que la clé ne correspond pas, et chiffre ce qu'il écrit à partir de là avec la clé qu'il a. Saisissez de nouveau chaque identifiant stocké, et créez de nouvelles clés d'API, de sonde et d'ingestion. Retirez le paramètre une fois `ENCRYPTION_SECRET` correct : un mélange de valeurs sous deux clés est plus difficile à récupérer que l'une ou l'autre. Quand la clé avec laquelle les données ont été écrites est perdue pour de bon, terminez plutôt par une étape délibérée : faites de la clé qu'a OneUptime celle de la base de données. Elle vous demande de taper `adopt`, écrit la vérification de clé de la base de données avec cette clé, pour que OneUptime la vérifie de nouveau à chaque démarrage, et liste les valeurs stockées qui ne se déchiffrent toujours pas avec elle, par table, colonne et ligne : ce sont les identifiants à saisir de nouveau. Retirez ensuite le paramètre, et le constat **Secret de chiffrement** de **Santé OneUptime** disparaît :

:::tabs
@tab Docker Compose
Depuis le dossier dans lequel OneUptime a été installé, voyez d'abord ce qu'elle liste, puis faites de la clé celle de la base de données :

```bash
npm run adopt-encryption-secret
npm run adopt-encryption-secret -- --apply
```

Retirez ensuite `ALLOW_ENCRYPTION_SECRET_MISMATCH` de `config.env` et exécutez `npm start`.
@tab Kubernetes
Appuyez sur **Adopter ENCRYPTION_SECRET** sur ce constat. Sur une grande base de données, sa liste peut s'arrêter après 20 secondes : l'essai à blanc dans un pod de l'application liste chaque valeur, et ne change rien :

```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime adopt-encryption-secret --database-only
```

Retirez ensuite `ALLOW_ENCRYPTION_SECRET_MISMATCH` de `extraEnv` et exécutez `helm upgrade`.
:::

Sur le démarrage rapide autonome, appuyez sur **Adopter ENCRYPTION_SECRET** sur ce constat, puis retirez `ALLOW_ENCRYPTION_SECRET_MISMATCH` du `.env` à côté de `compose.quickstart.yml` et lancez `docker compose -f compose.quickstart.yml up -d`.

## Renouveler ENCRYPTION_SECRET

Renouvelez `ENCRYPTION_SECRET` quand c'est encore la valeur d'exemple que livre `config.example.env`, ou quand elle a pu fuiter. Un renouvellement exécute OneUptime avec la nouvelle clé comme `ENCRYPTION_SECRET` et l'ancienne comme `ENCRYPTION_SECRET_PREVIOUS`, puis chiffre de nouveau chaque valeur stockée avec la nouvelle clé :

- Tant que `ENCRYPTION_SECRET_PREVIOUS` est défini, OneUptime lit ce que l'une ou l'autre clé a chiffré et n'écrit qu'avec la nouvelle : il continue donc de fonctionner tout du long, et un pod redémarré entre-temps lit tout.
- Chaque identifiant stocké est déchiffré avec la clé qui l'a écrit et chiffré de nouveau, table par table, par petits lots. Les hachages de recherche des clés de sonde, d'agent Runbook, d'agent, d'ingestion, de moniteur et de flux de travail sont recalculés à partir des clés elles-mêmes : celles-ci continuent donc de fonctionner.
- Les mots de passe, les clés d'API, la clé API principale, les jetons bearer SCIM et les secrets des flux de listes de blocage ne sont conservés que sous la forme d'un hachage de la clé, jamais en clair : ils ne peuvent donc pas être chiffrés de nouveau. Tant que `ENCRYPTION_SECRET_PREVIOUS` est défini, chacun fonctionne encore, et est haché de nouveau avec la nouvelle clé à sa première utilisation.
- Chaque utilisateur est déconnecté, car les jetons de connexion sont signés avec `ENCRYPTION_SECRET`, et chaque code de secours de l'authentification à deux facteurs cesse de fonctionner : les utilisateurs se reconnectent et créent de nouveaux codes de secours. Les liens de réinitialisation de mot de passe et de vérification déjà envoyés cessent aussi de fonctionner.
- Les exceptions, les détections de sécurité et les épisodes qu'ouvrent les incidents et alertes privés sont regroupés par des empreintes faites avec `ENCRYPTION_SECRET` : ceux qui arrivent après le renouvellement commencent de nouveaux groupes au lieu de rejoindre ceux d'avant. Une recherche des relectures de session d'un utilisateur final ne trouve les sessions enregistrées avant le renouvellement que tant que `ENCRYPTION_SECRET_PREVIOUS` est défini. Une demande d'effacement par utilisateur efface les sessions de la personne d'avant et d'après le renouvellement, quelle que soit celle de ses clés qu'elle indique.
- Les sauvegardes faites avant le renouvellement ne se restaurent qu'avec l'ancienne clé. Gardez-la avec elles.

Un essai à blanc ne change rien : il compte les lignes qui contiennent des valeurs chiffrées, vérifie qu'un échantillon d'entre elles se déchiffre avec l'ancienne clé, et liste les clés d'API et les jetons SCIM pas encore hachés de nouveau, et combien d'utilisateurs ne se sont pas connectés depuis. Un renouvellement qui s'arrête en cours de route, pour une raison quelconque, est relancé de la même façon, et reprend : ce qu'il a déjà chiffré de nouveau se lit avec la nouvelle clé et est laissé tel quel.

:::tabs
@tab Docker Compose
:::steps
### Voir ce que fait un renouvellement

Depuis le dossier dans lequel OneUptime a été installé :

```bash
npm run rotate-encryption-secret
```

Il s'arrête, sans rien changer, quand `ENCRYPTION_SECRET` n'est pas la clé avec laquelle la base de données a été chiffrée.

### Renouveler en une commande

```bash
npm run rotate-encryption-secret -- --apply
```

Il demande avant de commencer. Il copie ensuite `config.env` à côté, donne à `ENCRYPTION_SECRET` une nouvelle valeur aléatoire et à `ENCRYPTION_SECRET_PREVIOUS` l'ancienne, redémarre OneUptime avec les deux, et chiffre de nouveau chaque valeur stockée avec la nouvelle clé.

Quand `ENCRYPTION_SECRET` est lu depuis un fichier (`ENCRYPTION_SECRET_FILE`), `npm run rotate-encryption-secret -- --apply` ne modifie rien et affiche les étapes pour le renouveler sans mettre aucune des deux clés dans `config.env` : copiez la clé actuelle dans un second fichier de secret, montez-le pour l'application, définissez `ENCRYPTION_SECRET_PREVIOUS_FILE` dans `config.env` sur son chemin, placez une nouvelle clé (`openssl rand -hex 32`) dans le fichier que nomme `ENCRYPTION_SECRET_FILE`, puis exécutez de nouveau `npm run rotate-encryption-secret -- --apply`. Quand le renouvellement n'a plus aucune clé API ni aucun jeton SCIM à hacher de nouveau, retirez `ENCRYPTION_SECRET_PREVIOUS_FILE` de `config.env`, supprimez le fichier de l'ancienne clé et exécutez `npm start`.

### Retirer l'ancienne clé de config.env

Exécutez de nouveau `npm run rotate-encryption-secret` de temps en temps. Une fois qu'il ne liste plus aucune clé d'API ni aucun jeton SCIM à hacher de nouveau, ou que vous en avez créé de nouveaux pour ceux qu'il liste, retirez `ENCRYPTION_SECRET_PREVIOUS` de `config.env` et exécutez `npm start`. Un utilisateur qui ne s'était pas connecté d'ici là se connecte après avoir réinitialisé son mot de passe. Tant que le renouvellement n'est pas terminé, OneUptime ne démarre pas sans l'ancienne clé : remettez-la et relancez le renouvellement.
:::
@tab Kubernetes
:::steps
### Garder l'ancienne clé dans un Secret

Copiez la valeur avec laquelle tourne la release dans un Secret à part. Avec le Secret du chart :

```bash
kubectl create secret generic oneuptime-encryption-secret-previous -n <namespace> \
  --from-literal=encryption-secret="$(kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d)"
```

Avec la clé dans un fichier que nomme `ENCRYPTION_SECRET_FILE` (par exemple, monté depuis un volume CSI Secrets Store), vous n'avez pas besoin de copier l'ancienne clé dans un Secret Kubernetes : stockez-la dans un second fichier du même gestionnaire de secrets (comme `/mnt/secrets/encryption-secret-previous`) et faites pointer `encryptionSecretRotation.previousSecret.file` vers ce fichier à l'étape suivante.

### Exécuter les pods avec les deux clés

Définissez la nouvelle clé (`encryptionSecret`, ou le Secret que nomme `externalSecrets.encryptionSecret`), nommez l'ancienne, et mettez à niveau :

```yaml title="values.yaml"
encryptionSecret: <the new key, from openssl rand -hex 32>
encryptionSecretRotation:
  previousSecret:
    existingSecret:
      name: oneuptime-encryption-secret-previous
      passwordKey: encryption-secret
```

Attendez que chaque pod exécute la nouvelle release : un pod qui tourne encore avec seulement l'ancienne clé écrit des valeurs que le renouvellement doit retrouver.

Avec la clé dans un fichier, qui l'emporte sur `encryptionSecret`, laissez `encryptionSecret` tel quel : faites pointer `encryptionSecretRotation.previousSecret.file` vers le fichier monté qui contient l'ancienne clé (ce qui définit `ENCRYPTION_SECRET_PREVIOUS_FILE` et garde l'ancienne clé hors des Secrets Kubernetes), mettez à niveau, et attendez que chaque pod exécute la nouvelle release. Placez ensuite la nouvelle clé dans le gestionnaire de secrets du fichier, et redémarrez les pods, qui ne lisent le fichier qu'à leur démarrage : `kubectl rollout restart deployment -n <namespace>`. Le Job de renouvellement monte les mêmes volumes, communs à tout le chart, et lit les deux fichiers :

```yaml title="values.yaml"
encryptionSecretRotation:
  previousSecret:
    file: /mnt/secrets/encryption-secret-previous
```

### Exécuter le Job de renouvellement

Mettez à niveau une fois de plus avec `encryptionSecretRotation.runJob: true`. Le Job `<release>-rotate-encryption-secret-<revision>` chiffre de nouveau chaque valeur stockée avec la nouvelle clé. Son journal dit ce qu'il a fait, et liste les clés d'API et les jetons SCIM pas encore hachés de nouveau :

```bash
kubectl logs job/<release>-rotate-encryption-secret-<revision> -n <namespace>
```

Quand il échoue, mettez à niveau de nouveau pour le relancer : il reprend.

### Retirer l'ancienne clé de la release

Une fois que le journal du Job, ou une exécution ultérieure, ne liste plus aucune clé d'API ni aucun jeton SCIM à hacher de nouveau, remettez `runJob` à `false`, videz `encryptionSecretRotation.previousSecret`, et mettez à niveau. Tant que le renouvellement n'est pas terminé, les pods ne démarrent pas sans l'ancienne clé.
:::
:::

## Les autres secrets

Aucun de ceux-ci ne chiffre ce que stocke OneUptime : chacun peut donc être changé avec le seul paramètre, au prix indiqué.

Tant que `ONEUPTIME_SECRET` ou `REGISTER_PROBE_KEY` n'est pas défini ou garde une valeur que livre le dépôt OneUptime, ou qu'un mot de passe de magasin de données en garde une, la page **Santé OneUptime** de l'Admin Dashboard le signale, en nommant le paramètre et jamais sa valeur.

### ONEUPTIME_SECRET

La clé du cluster que les propres services de OneUptime se présentent les uns aux autres. Sur Docker Compose, définissez une nouvelle valeur dans `config.env` et exécutez `npm start`, qui recrée chaque conteneur avec elle. Sur Kubernetes, définissez `oneuptimeSecret` (ou `externalSecrets.oneuptimeSecret`) et mettez à niveau : tant que chaque pod n'exécute pas la nouvelle release, les appels entre un ancien pod et un nouveau sont refusés.

### REGISTER_PROBE_KEY

Ce qu'une sonde présente pour s'enregistrer comme sonde globale. Les sondes déjà enregistrées continuent de fonctionner. Une sonde que vous exécutez hors de l'installation s'enregistre avec la nouvelle valeur à partir de là : définissez-la là aussi. Sur Docker Compose, définissez-la dans `config.env` et exécutez `npm start` ; sur Kubernetes, définissez `registerProbeKey` (ou `externalSecrets.registerProbeKey`) et mettez à niveau.

### Clés des sondes et des agents Runbook

Les sondes globales et l'agent Runbook fournis présentent `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` et `GLOBAL_RUNNER_KEY`, et se réenregistrent avec elles à chaque démarrage : définissez une nouvelle valeur dans `config.env` et exécutez `npm start`, sans interruption de la supervision. Une sonde ou un agent Runbook ajouté à un projet a une clé que OneUptime a créée : le bouton **Réinitialiser la clé de la sonde** sur la page de la sonde, ou le bouton **Réinitialiser la clé du Runner** sur la page de l'agent Runbook, en crée une nouvelle, que vous donnez ensuite à la sonde ou à l'agent Runbook. Renouveler `ENCRYPTION_SECRET` garde chacune de ces clés fonctionnelle.

### Mots de passe des magasins de données

`DATABASE_PASSWORD` est celui de PostgreSQL, et PostgreSQL ne le prend que lorsqu'il crée sa base de données : changez d'abord le mot de passe dans PostgreSQL (`ALTER USER`), puis définissez la même valeur dans `config.env` et exécutez `npm start`. Les ClickHouse et Valkey qu'exécute Docker Compose prennent `CLICKHOUSE_PASSWORD` et `VALKEY_PASSWORD` à chaque démarrage : une nouvelle valeur dans `config.env` et `npm start` suffisent donc, et ClickHouse garde ses données. Un magasin de données que OneUptime n'exécute pas prend un nouveau mot de passe d'abord là où il est géré, puis dans les paramètres de OneUptime ou vos valeurs Helm.

### Clés VAPID

`VAPID_PUBLIC_KEY` et `VAPID_PRIVATE_KEY` (les valeurs `vapid` du chart) signent les notifications push du navigateur. Une nouvelle paire arrête chaque navigateur abonné avec l'ancienne : les utilisateurs réactivent les notifications du navigateur. Définissez les deux ensemble, puis exécutez `npm start` ou mettez à niveau.

### Clé de compte Let's Encrypt

`LETS_ENCRYPT_ACCOUNT_KEY` (le `letsEncrypt.accountKey` du chart, ou `letsEncrypt.existingSecret`) est le compte avec lequel OneUptime commande les certificats des domaines personnalisés. Laissée vide, OneUptime en crée une et la stocke chiffrée avec `ENCRYPTION_SECRET`. Une nouvelle clé est un nouveau compte : les certificats déjà délivrés continuent de fonctionner, et les renouvellements sont commandés avec le nouveau compte.
