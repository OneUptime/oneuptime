# Guide de durcissement

Verrouillez un OneUptime auto-hébergé pour un réseau réglementé ou isolé : exécutez ses conteneurs avec le moindre privilège dont ils ont besoin, gardez son trafic à l'intérieur de votre périmètre, et activez les contrôles que demandent les revues de sécurité. Chaque section nomme le paramètre qui s'en charge.

Il n'existe pas de DISA STIG pour OneUptime. Ce guide suit ce que les revues STIG et SRG demandent couramment à une application sur Kubernetes, et indique où une exigence est satisfaite par votre plateforme plutôt que par OneUptime. Votre évaluateur décide de ce dont votre autorisation a besoin.

:::cards
- [Moindre privilège](#exécuter-les-conteneurs-avec-le-moindre-privilège): Ce que chaque conteneur peut faire, et lesquels peuvent en faire plus et pourquoi.
- [Réseau](#garder-le-trafic-à-lintérieur-de-votre-périmètre): Aucune connexion sortante de lui-même, et politiques réseau.
- [Identité](#contrôler-qui-se-connecte): L'authentification unique pour tout le monde, deux facteurs, limites de session.
- [FIPS 140](#cryptographie-et-fips-140): Ce qu'utilisent les images de OneUptime, et où placer un module validé.
:::

## Exécuter les conteneurs avec le moindre privilège

Le chart Helm donne à chaque conteneur ce dont il a besoin et rien de plus, sans rien à régler. Les services de OneUptime s'exécutent sous l'UID 1000, la passerelle d'entrée sous l'utilisateur propre à nginx et la sonde sous l'UID 65532. Aucun ne s'exécute en root, n'obtient de droits supplémentaires pendant son exécution ni ne détient de jeton pour l'API Kubernetes. Ils s'exécutent sous le profil seccomp `RuntimeDefault`, sur un système de fichiers racine où ils ne peuvent pas écrire. Un espace de noms qui impose Pod Security `baseline` accepte tous les pods du chart.

Certains conteneurs gardent davantage, à dessein :

| Conteneur | Ce qu'il garde | Pourquoi |
| --- | --- | --- |
| PostgreSQL et ClickHouse | Ils démarrent en root, puis passent à leur propre utilisateur. | Pour donner à cet utilisateur les données qu'une installation a déjà. |
| Runner global | Le droit de changer d'utilisateur | Pour exécuter chaque étape sous un utilisateur à elle. |

Pour retirer aussi cela, comme l'exige un namespace qui impose Pod Security `restricted`, définissez une seule valeur. Chaque étape s'exécute alors sous l'utilisateur propre au Runner :

```yaml title="values.yaml"
platform:
  preset: restricted
```

Sur OpenShift, mettez `openshift`, et sur GKE Autopilot `gke-autopilot`. [Ce que chaque conteneur peut faire](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do) liste tous les conteneurs et leur utilisateur. Ce que vous définissez dans le `podSecurityContext` ou le `containerSecurityContext` d'un service l'emporte sur les valeurs du chart.

Le chart ne fixe pas de limites de CPU, à dessein. Un conteneur qui atteint la sienne est arrêté pour le reste de chaque dixième de seconde, même sur un nœud inactif, et toutes les requêtes auxquelles il répond attendent. Définissez `<service>.resources.limits.cpu` si l'une de vos politiques en exige.

## Garder le trafic à l'intérieur de votre périmètre

- **Aucune connexion sortante de lui-même.** Avec les valeurs de la page [Installation isolée (air-gapped)](/docs/installation/air-gapped#installer-depuis-votre-registre), OneUptime n'établit aucune connexion hors de votre réseau tant que personne ne configure une intégration. [Connexions sortant de votre réseau](/docs/self-hosted/architecture#connexions-sortant-de-votre-réseau) les liste toutes.
- **Politiques réseau.** Le chart ne crée aucune `NetworkPolicy`. Écrivez les vôtres : n'autorisez le trafic entrant que vers la passerelle d'entrée, autorisez les services à s'atteindre entre eux et à atteindre les bases de données et votre DNS, et refusez tout autre trafic sortant. Autorisez ensuite le trafic sortant de chaque intégration que vous configurez, comme votre serveur de messagerie.
- **Adresses privées.** Décidez ce que les moniteurs, les webhooks et les flux de travail peuvent atteindre à l'intérieur de votre réseau. Voir [Accès au réseau privé](/docs/self-hosted/private-network-access).
- Analyse antivirus en réseau isolé : avec le ClamAV intégré (`clamav.enabled: true` ou `COMPOSE_PROFILES=clamav`), définissez `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR`) sur un miroir interne de signatures CVD (avec `ssl.trustedCaBundle` ou `TRUSTED_CA_CERTIFICATES_FILE` pour les miroirs HTTPS à autorité de certification interne), ou définissez `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) avec des signatures préchargées dans `clamav.existingSignaturesPvc`, pour que ClamAV ne se connecte jamais à `database.clamav.net`.

## Chiffrer le trafic en transit

- Terminez TLS pour l'adresse de l'installation sur votre équilibreur de charge ou votre ingress, avec un certificat de votre propre autorité de certification. L'installation n'en commande un à Let's Encrypt que si vous activez `ssl.provision`.
- Laissez `ssl.skipVerification` désactivé. Il désactive la vérification des certificats pour chaque appel que fait l'installation ; faites plutôt confiance à votre autorité de certification interne, avec `ssl.trustedCaBundle`. Voir [Faire confiance à votre propre autorité de certification](/docs/self-hosted/private-network-access#faire-confiance-à-votre-propre-autorité-de-certification).
- Téléversez un certificat pour chaque page de statut sur un domaine propre : sans lui, l'installation le commande à Let's Encrypt. Voir [Certificats des pages de statut](/docs/status-pages/branding-and-domains#certificats-ssl).

## Tenir face à l'affluence

Une page de statut attire le plus de monde quand quelque chose est en panne, au moment où l'application est la plus chargée. La passerelle d'entrée décharge l'application de ce trafic :

- **Le micro-cache des pages de statut.** La passerelle garde ce que l'application répond au sujet d'une page de statut ouverte à tous, pendant les secondes que l'application autorise, répond elle-même aux visiteurs suivants, et continue de la servir pendant que l'application redémarre ou tombe en panne. Elle ne garde rien d'une page privée, d'une page protégée par un mot de passe ou par l'authentification unique, ni d'une page avec une liste d'autorisation d'adresses IP, et rien de ce qui est demandé avec un en-tête `Authorization`. La seule exception est le badge de statut intégré d'une page, que toute personne disposant de son lien peut voir : un badge que vous désactivez, ou dont vous régénérez le jeton, s'affiche encore à son ancien lien pendant 3 minutes au plus. Il est activé par défaut : `NGINX_STATUS_PAGE_PROXY_CACHE=false` dans `config.env`, ou `nginx.statusPageProxyCache.enabled: false` dans le chart Helm, le désactive.
- **Les fichiers des pages elles-mêmes.** La passerelle garde aussi les scripts, les feuilles de style et les polices des pages de OneUptime dont le nom change avec le contenu, que l'application permet à chacun de garder un an, si bien que les premières visites d'une foule les chargent depuis la passerelle, même pendant que l'application redémarre.
- **Une limite de débit par adresse de visiteur.** `NGINX_EDGE_RATE_LIMIT=true` dans `config.env`, ou `nginx.edgeRateLimit.enabled: true` dans le chart Helm, limite chaque adresse de visiteur à 60 requêtes par seconde sur les API publiques des pages de statut et du Dashboard, plus 120 d'un coup, et répond `429` au-delà. `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` et `NGINX_EDGE_RATE_LIMIT_BURST`, ou `requestsPerSecond` et `burst`, changent ces nombres. Ne l'activez que là où la passerelle voit l'adresse propre de chaque visiteur : derrière un proxy ou un équilibreur de charge qui la masque, tous les visiteurs partagent une seule limite. Voir [Adresses des visiteurs](/docs/installation/docker-compose#adresses-des-visiteurs), et `nginx.service.externalTrafficPolicy` dans le chart Helm.

## Contrôler qui se connecte

- **Authentification unique.** Connectez les gens avec SAML ou OpenID Connect auprès de votre fournisseur d'identité, dans chaque édition : voir [SSO](/docs/identity/sso) et, pour tous les projets à la fois, [SSO global](/docs/identity/global-sso). Un fournisseur d'identité qui accepte les identifiants PIV ou CAC les apporte ainsi à OneUptime.
- **Exigez-le.** Activez **Exiger le SSO pour la connexion** pour tout le serveur dans **Admin Dashboard > Paramètres > Authentification unique** : chaque projet exige alors le SSO de tous, sauf des administrateurs principaux, et la page de connexion ne propose que le SSO.
- **Liens de connexion.** La page de connexion propose d'envoyer par e-mail aux personnes un lien qui les connecte sans leur mot de passe ; l'authentification à deux facteurs s'applique toujours. Désactivez **Autoriser la connexion avec un lien envoyé par e-mail** sous **Admin Dashboard > Paramètres > Authentification** pour retirer cette option de la page et arrêter les liens déjà envoyés. Consultez [Se connecter avec un lien envoyé par e-mail](/docs/introduction/your-account#se-connecter-avec-un-lien-envoyé-par-e-mail).
- **Deux facteurs.** Les personnes qui se connectent avec un mot de passe peuvent ajouter une application d'authentification ou une clé de sécurité comme second facteur.
- **Deux facteurs pour les administrateurs principaux.** Activez **Exiger l'authentification à deux facteurs de chaque administrateur principal** dans **Admin Dashboard > Paramètres > Authentification**, et chaque administrateur principal qui se connecte avec un mot de passe ou un lien envoyé par e-mail passe aussi par une seconde étape, y compris celui qui devient administrateur principal plus tard. L'activer déconnecte les administrateurs principaux qui n'en ont pas, sauf dans la session qui l'a activé, et chacun d'eux configure une application d'authentification ou une clé de sécurité à sa prochaine connexion. Tant qu'il est activé, aucun administrateur principal ne peut désactiver la sienne. Les administrateurs principaux dont les comptes ont été créés par l'authentification unique sont laissés de côté : leur fournisseur d'identité demande le second facteur. Ce n'est que lorsqu'ils se connectent avec un lien envoyé par e-mail qu'ils passent aussi par une seconde étape.
- **Comptes.** Créez et supprimez les comptes depuis votre fournisseur d'identité avec [SCIM](/docs/identity/scim) (édition Enterprise), pour que la personne qui part perde l'accès quand son compte disparaît.
- **Suggestions d'invitation.** Pendant que l'on tape une adresse à inviter, OneUptime suggère les membres du projet, et ne propose tous les comptes du serveur qu'aux administrateurs principaux. Laissez **Suggérer tous les comptes de ce serveur** désactivé dans **Admin Dashboard > Paramètres > Authentification** si le serveur héberge plus d'une organisation : activé, il montre à quiconque peut inviter des gens dans un projet le nom et l'e-mail de chaque compte du serveur.
- **Rejoindre un projet sans invitation.** Toute personne ajoutée à une équipe accepte d'abord une invitation. Laissez **Ajouter des personnes aux équipes sans invitation** désactivé dans **Admin Dashboard > Paramètres > Authentification** si le serveur héberge plus d'une organisation : activé, il permet à quiconque peut ajouter des personnes à une équipe de faire entrer n'importe quel compte du serveur dans son projet sans demander à son titulaire. Consultez [Ajouter des personnes sans invitation](/docs/permissions/inviting-people#ajouter-des-personnes-sans-invitation).
- **Sessions.** Limitez la durée d'une connexion, et combien de temps elle peut rester inutilisée, avec [Durée de session](/docs/self-hosted/session-length) (édition Enterprise).
- **Moindre privilège.** Ne donnez à chaque personne, équipe et clé API que les autorisations dont elle a besoin, et une date d'expiration à chaque clé API. Voir [Autorisations](/docs/permissions/index).

### Laisser rentrer un administrateur principal

Un administrateur principal qui a perdu sa seconde étape ou son mot de passe demande à un autre administrateur principal de les réinitialiser. Le seul administrateur principal rentre de nouveau grâce à une commande, exécutée là où OneUptime tourne :

:::tabs
@tab Docker Compose
Depuis le dossier dans lequel OneUptime a été installé :

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime recover-admin you@example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime recover-admin you@example.com
```
:::

La commande supprime les applications d'authentification, les clés d'accès, les clés de sécurité et les codes de secours du compte, met fin à ses sessions et affiche un lien pour choisir un nouveau mot de passe. Le lien fonctionne une seule fois, pendant un jour, pour quiconque l'a. Si une seconde étape était demandée avant, elle l'est toujours : le compte en configure une nouvelle à sa prochaine connexion. La commande ne fonctionne que pour les administrateurs principaux, et elle est enregistrée dans le [journal d'audit](/docs/configuration/audit-logs) (édition Enterprise) de leurs projets.

Sur le démarrage rapide autonome, exécutez `docker compose -f compose.quickstart.yml exec -T app oneuptime recover-admin you@example.com`.

## Enregistrer ce qui se passe

- Activez les [Journaux d'audit](/docs/configuration/audit-logs) (édition Enterprise) dans chaque projet. Chaque entrée enregistre qui a agi, ce qu'il a fait à quelle ressource, et la modification ; personne ne peut modifier ni supprimer une entrée, et elle est conservée de 7 à 180 jours.
- Envoyez les entrées à votre SIEM, à votre récepteur syslog ou à votre stockage au fur et à mesure de leur enregistrement, pour les garder plus longtemps : voir [Export du journal d'audit](/docs/configuration/audit-log-export).
- Le journal d'audit de Kubernetes, et les journaux de votre équilibreur de charge et de vos nœuds, viennent de votre plateforme.

## Garder les secrets dans votre gestionnaire de secrets

Donnez au chart les mots de passe et les clés dont il a besoin sous forme de secrets Kubernetes que vous créez, via les valeurs `existingSecret` et `externalSecrets` du chart, plutôt que dans `values.yaml`. [Secrets](/docs/self-hosted/secrets) les liste tous, avec ce que casse le changement de chacun et la façon de le renouveler. Ne renouvelez `encryptionSecret` qu'avec le Job de renouvellement que cette page décrit : une nouvelle valeur seule rend illisibles tous les identifiants stockés. Gardez une copie de `ENCRYPTION_SECRET` avec vos sauvegardes : une sauvegarde restaurée sans elle lit comme vides tous les identifiants qu'elle contient.

### Lire les secrets depuis des fichiers

Chacun de ces paramètres peut aussi venir d'un fichier. Définissez `NAME_FILE` sur le chemin du fichier, comme `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`, et OneUptime lit `NAME` dans le fichier, sans les espaces ni les sauts de ligne qui l'entourent :

- `ENCRYPTION_SECRET`, `ENCRYPTION_SECRET_PREVIOUS`, `ONEUPTIME_SECRET` et `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD`, et les mots de passe de Valkey : `VALKEY_PASSWORD` et `VALKEY_SENTINEL_PASSWORD`
- Les secrets d'e-mail du serveur : `GLOBAL_EMAIL_SMTP_PASSWORD`, `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`, `GLOBAL_EMAIL_SENDGRID_API_KEY`, `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`, `GLOBAL_EMAIL_MAILGUN_API_KEY`, `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` et `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`, `VAPID_PRIVATE_KEY` et `LETS_ENCRYPT_ACCOUNT_KEY`
- `DATABASE_PASSWORD`, comme avant

Quand `NAME` et `NAME_FILE` sont tous deux définis, le fichier l'emporte. Au démarrage, le journal de OneUptime nomme chaque paramètre lu dans un fichier, et signale quand `NAME` contenait une autre valeur. Il n'écrit jamais dans le journal ce que contient un fichier. Un fichier illisible, ou vide, l'arrête, et le journal nomme le paramètre et le fichier.

### Docker Compose

`config.env` contient chaque mot de passe et chaque clé d'une installation Docker Compose, donc seul son propriétaire devrait pouvoir le lire :

- `npm start` et l'installateur créent `config.env` lisible et modifiable par son seul propriétaire (mode `600`). `npm start` fait de même avec un `config.env` que vous avez copié vous-même depuis `config.example.env`, avant d'y écrire les secrets.
- `npm start` et `npm run doctor` signalent un `config.env` plus ancien que d'autres utilisateurs du serveur peuvent lire ou modifier. Rendez-le privé avec `npm run doctor -- --fix`, ou avec :

```bash
chmod 600 config.env
```

- Exécutez `npm start`, `npm run update`, `npm run doctor` et `npm run backup` en tant que propriétaire de `config.env`, ou en root. Un autre utilisateur ne peut pas lire un `config.env` privé : `npm start`, `npm run update` et `npm run doctor` s'arrêtent, et disent à qui il appartient et quoi exécuter. Pour confier l'installation à un autre utilisateur, donnez-lui le fichier avec `sudo chown <user> config.env`.
- Aucun conteneur ne lit `config.env` : `npm start` en transmet les paramètres à Docker Compose. Un `config.env` privé ne change rien pour OneUptime lui-même.

Pour garder entièrement un secret hors de `config.env`, donnez-le à l'application comme secret Docker. Pour `ENCRYPTION_SECRET` :

:::steps
### Mettre la clé dans un fichier

Écrivez la clé avec laquelle OneUptime s'exécute dans un fichier que seule l'application peut lire. L'application s'exécute sous l'UID 1000. Gardez la même clé : une nouvelle ne peut pas lire ce que OneUptime a chiffré.

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### Donner le fichier à l'application

Créez `docker-compose.override.yml` à côté de `docker-compose.yml`, ou ajoutez ceci au vôtre :

```yaml title="docker-compose.override.yml"
services:
  app:
    secrets:
      - encryption_secret
  ingress:
    secrets:
      - encryption_secret
    environment:
      ENCRYPTION_SECRET_FILE: /run/secrets/encryption_secret
secrets:
  encryption_secret:
    file: /etc/oneuptime/encryption_secret
```

L'ingress ne lit la clé que lorsqu'il ne peut pas demander ses certificats à l'application.

### Faire pointer OneUptime vers le fichier

Dans `config.env`, videz `ENCRYPTION_SECRET` et nommez le fichier :

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### Redémarrer OneUptime

```bash
npm start
```

L'application indique où elle a lu la clé :

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

Elle affiche `ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.`
:::

Gardez une copie de la clé avec vos sauvegardes : `npm run backup` sauvegarde la base de données, et une base de données restaurée a besoin du même `ENCRYPTION_SECRET`.

Pour renouveler une clé gardée dans un fichier sans remettre l'ancienne clé dans `config.env`, copiez l'ancienne clé dans un second fichier de secret, montez-le pour l'application et définissez `ENCRYPTION_SECRET_PREVIOUS_FILE` dans `config.env` sur son chemin pendant que le renouvellement s'exécute.

`VAPID_PRIVATE_KEY`, `LETS_ENCRYPT_ACCOUNT_KEY`, `GLOBAL_TWILIO_AUTH_TOKEN` et les secrets `GLOBAL_EMAIL_` se déplacent de la même manière, sans l'ingress : seule l'application les lit. Gardez `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`, `CLICKHOUSE_PASSWORD` et `VALKEY_PASSWORD` dans `config.env` : l'ingress, les sondes, ainsi que le ClickHouse et le Valkey qu'exécute Docker Compose les y lisent aussi.

### Kubernetes

Le chart donne à chaque pod ses secrets depuis des Secrets Kubernetes. Pour les lire plutôt depuis votre gestionnaire de secrets, montez-les comme fichiers avec le [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/) et son fournisseur pour votre gestionnaire de secrets : HashiCorp Vault, AWS Secrets Manager, Azure Key Vault ou Google Secret Manager. Faites ensuite pointer `NAME_FILE` vers chaque fichier.

Créez dans le namespace de la release une `SecretProviderClass` nommée `oneuptime-secrets` qui place la clé dans un fichier nommé `encryption-secret`. Ajoutez ensuite à `values.yaml` :

```yaml title="values.yaml"
extraVolumes:
  - name: oneuptime-secrets
    csi:
      driver: secrets-store.csi.k8s.io
      readOnly: true
      volumeAttributes:
        secretProviderClass: oneuptime-secrets
extraVolumeMounts:
  - name: oneuptime-secrets
    mountPath: /mnt/secrets
    readOnly: true
extraEnv:
  - name: ENCRYPTION_SECRET_FILE
    value: /mnt/secrets/encryption-secret
```

Les `extraVolumes`, `extraVolumeMounts` et `extraEnv` de niveau supérieur atteignent chaque service qui lit ces secrets, si bien que chacun lit la même clé. Le chart définit toujours `ENCRYPTION_SECRET` depuis son Secret : le fichier l'emporte, et le journal de chaque pod nomme le fichier au démarrage.

Pour renouveler une clé montée depuis votre gestionnaire de secrets sans copier l'ancienne clé dans un Secret Kubernetes, montez l'ancienne clé comme second fichier (par exemple `/mnt/secrets/encryption-secret-previous`) et définissez `encryptionSecretRotation.previousSecret.file` sur son chemin. Le chart définit `ENCRYPTION_SECRET_PREVIOUS_FILE` sur chaque pod et sur le Job de renouvellement.

Avec `ONEUPTIME_SECRET_FILE`, `helm test`, le CronJob du doctor et le rapport de sauvegarde de CloudNativePG lisent la clé du cluster dans le même fichier : le chart monte donc aussi dans leurs pods le volume qui le contient. Les deux CronJobs s'exécutent sous leurs propres comptes de service, `<release>-doctor` et `<release>-postgresql-cnpg-backup-report` : un gestionnaire de secrets qui admet les comptes de service par leur nom doit aussi admettre ceux-ci.

Placez dans votre gestionnaire de secrets la clé avec laquelle l'installation s'exécute. Une nouvelle clé ne peut pas lire ce que OneUptime a chiffré. Ceci affiche la clé que le chart a créée :

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

Avec HashiCorp Vault, utilisez son fournisseur CSI. Le Vault Agent Injector a besoin d'annotations sur chaque pod, que le chart ne vous permet pas d'ajouter. Les mots de passe des bases de données qu'exécute le chart restent dans les Secrets du chart : les bases de données les y lisent.

## Protéger les données au repos

OneUptime garde la configuration et les files de tâches dans PostgreSQL, la télémétrie dans ClickHouse, et le cache dans Valkey. Chiffrez les volumes qu'ils utilisent avec votre plateforme de stockage. Sauvegardez-les, et testez les restaurations : l'édition Enterprise sauvegarde PostgreSQL et ClickHouse vers un stockage compatible S3 que vous exploitez, comme le décrit [Sauvegardes](/docs/installation/backups).

ClickHouse conserve aussi ses propres enregistrements. Il écrit chaque requête qu'il exécute dans `system.query_log`, avec ses valeurs renseignées, et aux niveaux de journalisation `debug` et `trace` il écrit les conditions qu'il planifie dans son journal de serveur et dans `system.text_log`. Les analyses de sécurité envoient les mots qu'elles recherchent de sorte qu'aucun de ces enregistrements ne les contienne, à aucun niveau de journalisation. Les lectures qui comparent les valeurs d'une personne les envoient de la même manière, et sur un cluster elles restent aussi hors de la requête que chaque shard reçoit et consigne : une adresse que quelqu'un recherche à côté du jeton derrière lequel une règle de masquage la cache, les e-mails, adresses, URL et empreintes d'un dossier de sécurité, les valeurs recherchées dans le renseignement sur les menaces, les entrées d'une liste de surveillance, les adresses dont le trafic réseau est lu, un nom de métrique qui contient une valeur, et les motifs d'un type de données, y compris les vôtres. Si vous réglez ClickHouse sur son ancien analyseur (`enable_analyzer = 0`), les lignes `trace` de certaines versions, dont la 24.8, peuvent encore montrer une valeur que l'une de ces lectures recherche par un index. Les autres lectures envoient leurs valeurs telles quelles, comme le texte d'une recherche dans les journaux ou une adresse saisie dans un filtre. Le ClickHouse de OneUptime journalise au niveau `warning` et ne garde ses journaux système que pendant une durée limitée. Si vous exécutez votre propre ClickHouse, faites de même : définissez `<logger><level>warning</level></logger>`, et un TTL sur `system.query_log` et `system.text_log`, comme le font les fichiers de [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d).

## Appliquer les correctifs

Vérifiez chaque version avant qu'elle ne s'exécute, comme le montre [Sécurité de la chaîne d'approvisionnement](/docs/self-hosted/supply-chain-security), et lisez ses notes dans [Mise à niveau](/docs/installation/upgrading). OneUptime publie ses avis de sécurité sur GitHub ; sur un réseau sans accès à Internet, la [vérification de mise à jour](/docs/self-hosted/update-checks) peut les lire depuis un miroir et prévenir vos administrateurs principaux quand l'un d'eux concerne la version que vous exécutez.

La passerelle d'entrée exécute nginx, que OneUptime intègre à son image `nginx`, si bien que les correctifs de sécurité de nginx vous parviennent dans les versions de OneUptime. Pour voir quel nginx exécute votre passerelle (avec Docker Compose, depuis le dossier où vous avez installé OneUptime) :

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec ingress nginx -v
```
@tab Kubernetes
```bash
kubectl exec -n <namespace> deploy/<release>-nginx -- nginx -v
```
:::

### Désactivez HTTP/2 jusqu'à ce que vous puissiez mettre à niveau

La passerelle ne parle HTTP/2 sur le port HTTPS de l'adresse propre de votre installation que lorsqu'elle termine elle-même TLS pour cette adresse, avec un certificat Let's Encrypt (`PROVISION_SSL=true` avec Docker Compose, `ssl.provision: true` avec Kubernetes) ou le vôtre (`SSL_CERTIFICATE_FILE`, `ssl.certificate.existingSecret`), et sans TLS sur son port OTLP sur gRPC, 4317. Quand un équilibreur de charge ou un ingress à vous termine TLS devant elle, la passerelle ne parle que HTTP/1.1 sur le port HTTPS.

Donc, quand nginx corrige une vulnérabilité de HTTP/2 et que vous ne pouvez pas encore mettre à niveau OneUptime, désactivez HTTP/2 sur une passerelle qui termine TLS. La mise à niveau est le correctif, et ce paramètre ferme HTTP/2 en attendant. Par exemple, nginx 1.30.7 a corrigé CVE-2026-123007 et CVE-2026-123633, qui permettaient à quiconque peut atteindre la passerelle de faire planter ses processus worker, et peut-être d'y exécuter du code. Une passerelle sur un nginx plus ancien présente les deux, et vient d'une version qui n'a pas encore ce paramètre : mettez-la à niveau.

:::tabs
@tab Docker Compose
```bash title="config.env"
NGINX_HTTP2=off
```

Recréez ensuite les conteneurs avec le nouveau `config.env` :

```bash
npm run start
```
@tab Kubernetes
```yaml title="values.yaml"
nginx:
  http2: false
```

Appliquez-le ensuite :

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

Le journal de la passerelle indique alors `HTTP/2 is off`. Une requête qui demande HTTP/2 obtient HTTP/1.1 : ceci affiche `1.1` tant que HTTP/2 est désactivé, et `2` tant qu'il est activé.

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **Ce qui cesse de fonctionner.** OTLP sur gRPC vers l'adresse de votre installation. gRPC a besoin de HTTP/2, donc la passerelle refuse la connexion d'un exportateur, et l'exportateur signale une erreur TLS concernant le protocole applicatif. OTLP sur HTTP continue de fonctionner, et les navigateurs passent à HTTP/1.1.
- **Combien de temps cela dure.** Jusqu'à ce que vous le rétablissiez : `NGINX_HTTP2=on`, ou `nginx.http2: true` avec Kubernetes. Les redémarrages et les mises à niveau le conservent, donc rétablissez-le une fois que votre passerelle exécute un nginx corrigé. D'ici là, `npm start` et `npm run doctor` avec Docker Compose, et `helm install` et `helm upgrade` avec Kubernetes, indiquent qu'il est désactivé.
- **Ce qu'il ne corrige pas.** Tout ce qui est hors de HTTP/2. nginx 1.30.7 a aussi corrigé CVE-2026-118899, un déni de service via TLS 1.3 qui atteint chaque écouteur HTTPS doté d'un certificat, y compris ceux des pages de statut sur un domaine propre. Seule la mise à niveau corrige cela.

## Cryptographie et FIPS 140

Les images de OneUptime ne sont pas des builds validés FIPS 140. Ses services sont compilés avec les bibliothèques cryptographiques qu'ils utilisent, comme OpenSSL et AWS-LC, et aucune d'elles n'est un module validé FIPS 140. PostgreSQL, ClickHouse et Valkey utilisent leurs propres bibliothèques cryptographiques. Exécuter vos nœuds en mode FIPS ne change pas ce qui s'exécute dans les conteneurs.

Là où une cryptographie validée FIPS 140 est exigée :

- Terminez le TLS qui vient de l'extérieur du cluster sur un équilibreur de charge ou un contrôleur d'ingress qui utilise un module validé, et gardez le réseau interne du cluster à l'intérieur de votre périmètre.
- Chiffrez les volumes des bases de données avec le module validé de votre plateforme de stockage.
- Parlez de vos exigences à [OneUptime](mailto:sales@oneuptime.com).

### Cryptographie post-quantique (échange de clés hybride TLS 1.3)

Lorsque l'ingress nginx de OneUptime termine TLS (pour les pages de statut sur des domaines personnalisés ou pour l'adresse de votre installation avec `PROVISION_SSL=true` / `SSL_CERTIFICATE_FILE`), il utilise `TLSv1.2 TLSv1.3` par défaut et donne la priorité aux groupes hybrides post-quantiques ML-KEM avant le repli ECDHE classique :

- **Groupes hybrides par défaut :** `X25519MLKEM768`, `SecP256r1MLKEM768` et `SecP384r1MLKEM1024` (NIST FIPS 203 ML-KEM combiné à X25519 / NIST P-256 / P-384 classique), avec repli automatique vers `X25519`, `prime256v1`, `secp384r1` et `secp521r1` pour les clients qui n'annoncent pas de groupes hybrides.
- **TLS 1.3 strict ou groupes personnalisés :** Définissez `NGINX_SSL_PROTOCOLS="TLSv1.3"` (`nginx.sslProtocols: "TLSv1.3"` dans Helm) pour désactiver TLS 1.2, ou remplacez `NGINX_SSL_ECDH_CURVE` (`nginx.sslEcdhCurve` dans Helm) pour personnaliser la liste des groupes OpenSSL. Les protocoles obsolètes (`TLSv1`, `TLSv1.1`, `SSLv3`) ne sont jamais acceptés. L'ingress ne propose que les groupes que connaît l'OpenSSL auquel son nginx est lié, dans votre ordre, et son journal nomme ceux qu'il a écartés, comme les groupes ML-KEM avant OpenSSL 3.5, ou une faute de frappe : s'il n'en connaît aucun, il propose `auto`, le choix propre d'OpenSSL.
- **Observabilité et vérification :** Chaque ligne HTTPS du journal d'accès de l'ingress enregistre `tls_proto`, `tls_cipher` et `tls_group` (`$ssl_curve`), vous permettant d'auditer la part du trafic négociant ML-KEM hybride par rapport à ECDHE classique. Vous pouvez également tester un point de terminaison en direct avec OpenSSL 3.5+ :

```bash
openssl s_client -connect oneuptime.example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -E 'Protocol|Cipher|Negotiated TLS1\.3 group'
```

Cela protège l'accord de clés TLS 1.3 contre la collecte de trafic en vue d'un déchiffrement ultérieur. Les certificats serveur X.509 restent classiques (ECDSA/RSA) en attendant la standardisation des signatures post-quantiques par les autorités de certification publiques et les navigateurs, et la remarque FIPS 140 ci-dessus continue de s'appliquer.

## Liste de contrôle

| Exigence | Où elle est satisfaite |
| --- | --- |
| Conteneurs exécutés sans root, sans élévation de privilèges, avec les capacités retirées | Les valeurs par défaut du chart Helm, et `platform.preset: restricted` pour les bases de données et le Runner global |
| Aucune connexion sortante inutile | Les valeurs de l'installation isolée, et vos politiques réseau |
| Transport chiffré | TLS sur votre équilibreur de charge ou votre ingress |
| Connexion centralisée, authentification multifacteur | Le SSO avec **Exiger le SSO pour la connexion**, les facteurs de votre fournisseur d'identité |
| Cycle de vie des comptes | SCIM depuis votre fournisseur d'identité |
| Limites de session | Durée de session |
| Piste d'audit infalsifiable, conservée de façon centralisée | Journaux d'audit et Export du journal d'audit |
| Logiciel de source connue | Signatures des images et du chart, SBOM, rapports de vulnérabilités |
| Secrets tenus hors des fichiers lisibles | `config.env` lisible par son seul propriétaire ; paramètres `NAME_FILE` avec des secrets Docker ou un volume de secrets CSI |
| Cryptographie validée FIPS 140 | Votre équilibreur de charge, votre ingress et votre stockage, comme ci-dessus |

## Étapes suivantes

:::cards
- [Correspondance des contrôles NIST SP 800-53](/docs/self-hosted/nist-800-53): Chaque famille de contrôles, ce que couvre OneUptime, ce qui reste de votre ressort.
- [Sécurité de la chaîne d'approvisionnement](/docs/self-hosted/supply-chain-security): Vérifiez chaque image et le chart avant qu'ils ne s'exécutent.
- [Installation isolée (air-gapped)](/docs/installation/air-gapped): Faites passer une version dans un réseau sans Internet.
:::
