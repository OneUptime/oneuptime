# Docker Compose

Exécutez une instance OneUptime complète et gratuite sur un seul serveur Linux avec Docker Compose. Cette page vous mène d'un serveur vierge à une instance en fonctionnement, puis couvre HTTPS, le durcissement pour la production, les sauvegardes, les mises à jour et la désinstallation. Pour travailler plutôt sur le code de OneUptime lui-même, voir [Développement local](/docs/installation/local-development).

:::cards
- [Installer OneUptime](#installer-oneuptime): D'un serveur vierge à votre premier compte, en cinq étapes.
- [Configurer HTTPS](#configurer-https): Laisser OneUptime obtenir un certificat, ou placer votre propre proxy devant.
- [Liste de contrôle pour la production](#liste-de-contrôle-pour-la-production): Ce qu'il faut régler avant l'arrivée du vrai trafic.
- [Mettre à jour OneUptime](#mettre-à-jour-oneuptime): Passer à la dernière version.
:::

## Fonctionnement

Docker Compose exécute chaque partie de OneUptime sous forme de conteneur sur votre serveur. Tout le trafic entre par le conteneur `ingress`, qui l'achemine vers l'`app`. L'application conserve ses données dans PostgreSQL et ClickHouse. Une sonde intégrée exécute les vérifications de vos moniteurs et renvoie les résultats via l'ingress.

```mermaid title="Le déploiement Docker Compose"
flowchart TB
    Users["Utilisateurs et agents"]
    Proxy["Votre reverse<br/>proxy, facultatif"]
    Targets["Sites que vous surveillez"]
    subgraph Server["Votre serveur"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1,<br/>browser-runner"]
        Runner["global-runner"]
        subgraph Data["Stockages de données"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"sans proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    Probe -->|résultats| Ingress
    Runner -->|tâches| App
    Probe -->|vérifications| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| Service | Image | Ce qu'il fait |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | Reçoit tout le trafic sur les ports 80 et 443 et l'achemine vers l'application. Sert HTTPS quand OneUptime gère le certificat. |
| `app` | `oneuptime/app` | Le tableau de bord, l'API, les pages de statut, l'ingestion de télémétrie et les workers en arrière-plan. |
| `probe-1` | `oneuptime/probe` | Une sonde globale qui exécute les vérifications de vos moniteurs. Elle utilise le réseau de l'hôte. |
| `browser-runner` | `oneuptime/browser-runner` | Les navigateurs dans lesquels `probe-1` exécute les moniteurs synthétiques : Chromium et Firefox. Seule `probe-1` y a accès. Une sonde que vous exécutez vous-même a besoin du sien : voir [Exécuter des moniteurs synthétiques](/docs/probe/custom-probe#exécuter-des-moniteurs-synthétiques). |
| `global-runner` | `oneuptime/runner` | Le Runner global intégré, qui exécute les étapes JavaScript des runbooks et les corrections de code de OneUptime AI pour tous les projets. |
| `postgres` | `postgres:17` | Configuration et état : moniteurs, incidents, utilisateurs. Stockés dans le volume `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.8.80.15` | Télémétrie : logs, métriques, traces et exceptions. Stockées dans le volume `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | Un cache que se partagent plusieurs serveurs OneUptime. Une seule `app` garde son cache dans son propre processus, ce service ne démarre donc pas de lui-même : le profil `ha` de `COMPOSE_PROFILES` le démarre, tout comme n'importe quel profil de la surcharge montée en charge. |

Une nouvelle installation exécute `postgres:17` : `npm start` définit `POSTGRES_VERSION=17` dans `config.env` avant le premier démarrage de PostgreSQL. Une installation dont le `config.env` n'a pas de `POSTGRES_VERSION` exécute `postgres:15` jusqu'à ce que `npm run upgrade-postgres` la fasse passer à PostgreSQL 17 et au volume `postgres-17`, comme le décrit [Passer PostgreSQL à une version majeure plus récente](#passer-postgresql-à-une-version-majeure-plus-récente). Le démarrage rapide autonome exécute `postgres:15`.

Sans Valkey, l'`app` garde dans sa propre mémoire ce que Valkey garderait. Elle l'écrit dans PostgreSQL quand elle s'arrête : redémarrer ou mettre à jour OneUptime ne perd donc rien. Si elle est tuée ou si son serveur tombe en panne, tous ceux qu'elle allait alerter sont quand même alertés : seules les dernières secondes de quelques comptages sont perdues, et une personne qui se connectait à cet instant recommence. Si vous donnez plus tard un Valkey à OneUptime, ou si vous le désactivez à nouveau, ce qui a été compté suit, et ce qui ne doit pas se perdre reste dans PostgreSQL.

> [!NOTE]
> Pour exécuter le service `valkey`, ajoutez `ha` à `COMPOSE_PROFILES` et définissez `VALKEY_HOST=valkey` dans `config.env`. Il exécute [Valkey](https://valkey.io), le fork sous licence BSD de Redis 7.2, configuré via les paramètres `VALKEY_*`. Tout serveur parlant le protocole Redis convient : pointez `VALKEY_HOST` vers un Redis managé si vous préférez. Ces paramètres s'appelaient `REDIS_*` jusqu'à la 13.0.0 ; les anciens noms sont toujours lus, et le conteneur répond toujours au nom d'hôte `redis`. Un ancien `config.env` n'a besoin d'aucune modification : quand son `VALKEY_HOST` ou son `REDIS_HOST` désigne le service `valkey` et que rien ne le démarre, `npm start` vide ce paramètre et le dit.

Pour la production à grande échelle, ou quand vous avez besoin de haute disponibilité, utilisez plutôt le [chart Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) sur Kubernetes : Docker Compose exécute une seule copie de chaque service sur un seul serveur. Voir [Déplacer OneUptime](/docs/installation/move) pour y transférer une installation, avec ses données et ses clés.

## Prérequis

Choisissez la taille du serveur selon ce que vous allez y exécuter. C'est la télémétrie (logs, métriques, traces) qui détermine la mémoire et le disque ; consultez [Dimensionnement et planification de la capacité](/docs/installation/sizing) une fois vos volumes connus.

| | Recommandé | Minimum pour un homelab |
| --- | --- | --- |
| **Mémoire** | 16 Go | 8 Go |
| **CPU** | 8 cœurs | 4 cœurs |
| **Disque** | 400 Go | 20 Go |
| **Système** | Ubuntu 22.04, ou un autre Linux basé sur Debian, Ubuntu ou RHEL | Le même |
| **Architecture** | x86-64 (`amd64`) ou ARM (`arm64`) | La même |

Le minimum pour un homelab convient à un usage personnel et expérimental — certains font tourner OneUptime sur un Raspberry Pi.

Docker garde les bases de données de OneUptime sous sa racine de données, `/var/lib/docker`, sur le disque système, sauf si vous la déplacez. Quand le grand disque du serveur en est un autre, voir [Mettre les données de OneUptime sur leur propre disque](#mettre-les-données-de-oneuptime-sur-leur-propre-disque) avant le premier démarrage.

Il vous faut aussi :

- **Docker** avec le plugin **Docker Compose v2** (la commande `docker compose`).
- **Git**, pour récupérer OneUptime.
- **Node.js et npm**, qui exécutent les scripts `npm start` et `npm run update` qui enveloppent Docker Compose.
- **Ports 80, 443 et 4317** libres sur le serveur. Le tableau ci-dessous liste chaque port que OneUptime utilise sur l'hôte.

| Port de l'hôte | Utilisé par | Paramètre | À quoi il sert |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | Le tableau de bord, l'API, l'ingestion de télémétrie et la validation Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS pour votre instance quand OneUptime gère le certificat, et pour les pages de statut et tableaux de bord sur des domaines personnalisés. |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | L'OTLP sur gRPC sans TLS, depuis les exportateurs OpenTelemetry et depuis votre propre proxy. Laissez le paramètre vide pour le fermer. Voir [Envoyer l'OTLP sur gRPC](#envoyer-lotlp-sur-grpc). |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Permet à `npm run backup` et à `restore.sh` de joindre PostgreSQL depuis le serveur lui-même. Il n'est publié que sur `127.0.0.1`. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | Le serveur propre à la sonde. Rien hors du serveur n'en a besoin. |
| 4100 | `browser-runner` | `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` | L'endroit où `probe-1` lui remet les vérifications synthétiques, sur `127.0.0.1` uniquement. Quand un autre programme occupe le port, `npm start` le dit : mettez ici un port libre. |
| 5140, UDP et TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Le syslog de vos équipements réseau. Voir [Événements réseau](/docs/monitor/network-events). |
| 2055, 4739 et 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | Le NetFlow, l'IPFIX et le sFlow de vos équipements réseau. Voir [Trafic réseau](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | Les traps SNMP. Si un autre programme du serveur occupe ce port, définissez un port supérieur à 1024, comme `1162`, et envoyez-y les traps de vos équipements. Voir [Surveillance des équipements réseau](/docs/monitor/network-device-monitor). |

`probe-1` utilise le réseau de l'hôte : il écoute donc le syslog, les enregistrements de flux et les traps SNMP sur toutes les adresses du serveur. Ne laissez que vos équipements réseau atteindre ces ports à travers votre pare-feu. Pour fermer un récepteur, mettez son paramètre à `false` dans `config.env` et exécutez `npm start` : `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (les trois ports de flux) ou `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. Un port de flux réglé sur `0` ferme ce seul port. La surcharge faible RAM, `docker-compose.low-ram.yml`, laisse le récepteur syslog et le collecteur de flux désactivés.

Ces ports n'ont pas besoin d'être libres. Quand un autre programme en occupe un, ce récepteur reste désactivé et le reste de OneUptime tourne. Le journal de la sonde indique quel port elle n'a pas pu ouvrir, et `npm run doctor` nomme le paramètre qui le déplace.

Il existe aussi une [vidéo pas à pas](https://youtu.be/j1SWmMW2oL4) de l'installation.

## Installer OneUptime

Sur un serveur Ubuntu, Debian ou basé sur RHEL tout neuf, une seule commande peut exécuter pour vous les étapes ci-dessous. Elle installe Docker, Git et Node.js s'ils manquent, clone la branche release dans un dossier `oneuptime`, demande l'adresse que les gens utiliseront et lance `npm start` :

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

Elle demande aussi l'adresse e-mail et le mot de passe du compte administrateur, ainsi que votre serveur de messagerie ; Entrée permet de passer l'un comme l'autre. Une fois OneUptime démarré, elle lance `npm run finish-setup`. Celui-ci vérifie le compte administrateur, HTTPS, l'e-mail avec un e-mail de test envoyé à l'administrateur, la sonde et les sauvegardes, et attend quelques minutes ce qui arrive tout seul, comme le certificat de Let's Encrypt. Il se termine par un seul résumé qui dit quoi faire pour chaque point qui n'est pas réglé. Lancez `npm run finish-setup` dans le dossier `oneuptime` pour vérifier à nouveau.

Pour installer sans questions, par exemple depuis cloud-init, donnez les réponses sous forme de variables d'environnement. Les commentaires en tête du script d'installation les listent toutes. Cette commande configure HTTPS avec Let's Encrypt, le compte administrateur et l'e-mail, et désactive l'inscription :

```bash
curl -fsSL https://oneuptime.com/install.sh | \
  ONEUPTIME_HOST=oneuptime.example.com \
  ONEUPTIME_HTTPS_MODE=letsencrypt \
  ONEUPTIME_FIRST_ADMIN_EMAIL=admin@example.com \
  ONEUPTIME_FIRST_ADMIN_PASSWORD='a passphrase of 15 characters or more' \
  ONEUPTIME_SMTP_HOST=smtp.example.com \
  ONEUPTIME_SMTP_USERNAME=alerts@example.com \
  ONEUPTIME_SMTP_PASSWORD='your mail password' \
  ONEUPTIME_DISABLE_SIGNUP=true \
  bash
```

Sur un serveur avec systemd, le programme d'installation fait aussi démarrer Docker à chaque démarrage du serveur (`systemctl enable docker`), pour que OneUptime revienne après un redémarrage.

C'est ainsi qu'on exécute OneUptime en production : le programme d'installation met en place l'[installation complète depuis le dépôt](#installation-complète-depuis-le-dépôt) ci-dessous, que `npm run update`, `npm run backup`, `npm run restore` et `npm run doctor` maintiennent en marche. Le [démarrage rapide autonome](#démarrage-rapide-autonome-sans-clonage-sans-nodejs) sert à essayer OneUptime.

### Démarrage rapide autonome (sans clonage, sans Node.js)

Le démarrage rapide exécute OneUptime à partir d'un seul fichier, pour l'essayer : pour un serveur sur lequel vous comptez, utilisez le programme d'installation ci-dessus. Le démarrage rapide n'a aucun des outils de l'installation complète :

- `npm run update`, qui ajoute les nouveaux paramètres, applique les valeurs par défaut modifiées et s'arrête avant qu'une mise à jour ne saute une version majeure : [Mettre à jour le démarrage rapide](#mettre-à-jour-le-démarrage-rapide) télécharge plutôt le fichier à nouveau.
- `npm run backup` et `npm run restore`, et ce que Configuration du serveur dans l'Admin Dashboard montre de leurs sauvegardes : [Sauvegarder le démarrage rapide](#sauvegarder-le-démarrage-rapide) le fait à la main.
- `npm run doctor`, et les vérifications que `npm start` fait avant et après le démarrage de OneUptime : le démarrage rapide a son propre doctor, ci-dessous.
- Des limites de mémoire adaptées au serveur : avec moins de 16 Go de mémoire, définissez-les vous-même dans `.env`, comme le montre l'en-tête du fichier.
- Les overlays low-RAM et scale.
- L'OTLP sur gRPC sur le port 4317, que l'installation complète ouvre : le démarrage rapide ne l'ouvre que si `.env` définit `ONEUPTIME_OTLP_GRPC_PORT`, comme l'indique l'en-tête du fichier.

Si vous disposez déjà de Docker avec le plugin Compose v2 et souhaitez démarrer OneUptime sans cloner le dépôt ni installer Node.js sur l'hôte, téléchargez le fichier autonome `compose.quickstart.yml`, avec à côté le profil seccomp de la sonde, et démarrez-le dans ce dossier :

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

Au premier démarrage, `init-secrets` génère des secrets aléatoires de 256 bits dans des volumes Docker persistants afin que les redémarrages les réutilisent automatiquement, et la configuration de ClickHouse est directement intégrée au fichier Compose. Le service `browser-runner` exécute les navigateurs de vos moniteurs synthétiques verrouillés comme dans l'installation complète, avec le profil seccomp de `compose.quickstart.seccomp.json` : gardez-le dans le même dossier, sinon le démarrage s'arrête avant de rien changer.

Pour définir un `HOST` personnalisé, HTTPS, des ports, l'e-mail ou vos propres secrets, placez un fichier `.env` standard à côté de `compose.quickstart.yml` et relancez `docker compose -f compose.quickstart.yml up -d`. Chaque paramètre que [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) prévoit pour l'application, l'ingress, la sonde et le Runner y fonctionne, avec la même valeur par défaut que dans l'installation complète. Mettez une valeur qui contient un `$` ou un `#` entre apostrophes, par exemple `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'` : sans elles, Compose lit le `$` comme le début d'une variable et le `#` comme le début d'un commentaire.

Créez ensuite le compte administrateur avec le lien d'inscription que l'application écrit dans son journal une fois démarrée : seul ce lien, qui contient le jeton de configuration du serveur, peut créer le premier compte. Cette commande le trouve :

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

Quand quelque chose ne fonctionne pas, lancez le doctor du démarrage rapide à côté de `compose.quickstart.yml`. Il tourne sur l'image de OneUptime lui-même, sur le réseau du démarrage rapide : il n'a donc besoin ni du dépôt ni de Node.js :

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

Il vérifie que PostgreSQL et ClickHouse répondent (et Valkey, quand `.env` en indique un) et que l'application est prête, demande à OneUptime ce qu'il voit de lui-même, comme le fait `npm run doctor`, et liste ce qui ne va pas, le plus grave d'abord, chaque point avec sa correction, puis ce qui est bon à savoir sans être une faute, marqué •, comme les produits désactivés. Il se termine avec `1` quand quelque chose marqué ✗ est à corriger, et accepte `--json` et `--quiet` comme `npm run doctor`. Il ne voit pas les conteneurs eux-mêmes, et dit d'exécuter `docker compose -f compose.quickstart.yml ps` pour eux, sauf si vous lui confiez le socket Docker, en lecture seule, pour cette exécution :

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

:::details Exécuter le démarrage rapide autonome sur Unraid avec Compose Manager
Installez Compose Manager (ou Compose Manager Plus) depuis l'onglet Apps d'Unraid, puis créez des dossiers persistants sur un partage `appdata` stocké sur SSD ou cache afin que PostgreSQL, ClickHouse et les secrets générés restent en dehors de `docker.img` :

```bash
mkdir -p /mnt/user/appdata/oneuptime/{postgres,clickhouse,server-secrets,agent-secrets}
```

Dans Unraid, ouvrez Docker, cliquez sur Add Stack et nommez la pile `oneuptime`. Collez `https://oneuptime.com/compose.quickstart.yml` dans l'onglet Compose et remplacez le bloc `volumes:` en bas du fichier par celui-ci : les données et les secrets vont dans ces dossiers, et les autres volumes restent dans `docker.img` :

```yaml title="compose.quickstart.yml"
volumes:
  postgres:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/postgres
  clickhouse:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/clickhouse
  server-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/server-secrets
  agent-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/agent-secrets
  runner-secrets:
  postgres-secrets:
  clickhouse-secrets:
  valkey-secrets:
  ingress-secrets:
  valkey:
  clamav:
  browser-runner-key:
  telemetry-wal:
```

La pile a aussi besoin de `compose.quickstart.seccomp.json`, le profil de sécurité des navigateurs de la sonde, à côté de son fichier Compose : sans lui, rien ne démarre. Téléchargez-le dans le dossier de la pile depuis le terminal d'Unraid (voici celui d'une pile nommée `oneuptime` ; si vous avez choisi un autre nom ou un autre dossier, utilisez celui-là) :

```bash
curl -fsSL https://oneuptime.com/compose.quickstart.seccomp.json -o /boot/config/plugins/compose.manager/projects/oneuptime/compose.quickstart.seccomp.json
```

L'interface WebGUI d'Unraid utilise les ports 80 et 443 ; déplacez donc OneUptime vers d'autres ports dans l'onglet ENV et définissez `HOST` sur l'adresse et le port de votre serveur Unraid (ou placez votre proxy inverse devant avec `HOST=oneuptime.example.com`, `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` et `TRUSTED_PROXY_HOPS=2`) :

```ini title=".env"
HOST=192.168.1.50:8080
HTTP_PROTOCOL=http
ONEUPTIME_HTTP_PORT=8080
STATUS_PAGE_HTTPS_PORT=8443
```

Dans `compose.quickstart.yml`, `probe-1` joint `ingress` via le réseau bridge interne `oneuptime`, donc modifier les ports de l'hôte ne déconnecte pas la sonde intégrée. Cliquez sur Compose Up puis ouvrez `http://192.168.1.50:8080`.
:::

### Installation complète depuis le dépôt

:::steps
### Cloner la branche release

La branche `release` contient les fichiers de la dernière version.

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Créer config.env

Tous les paramètres de OneUptime se trouvent dans `config.env`. Partez de l'exemple :

```bash
cp config.example.env config.env
```

`config.env` contiendra chaque mot de passe et chaque clé de votre installation. `npm start` le rend lisible et modifiable par vous seul (mode `600`) avant d'y écrire, et avertit quand un `config.env` peut être lu par d'autres utilisateurs du serveur. Voir [Garder les secrets dans votre gestionnaire de secrets](/docs/self-hosted/hardening#garder-les-secrets-dans-votre-gestionnaire-de-secrets).

`config.example.env` liste les paramètres que la plupart des installations changent. Tout autre paramètre que lit le serveur de OneUptime fonctionne aussi dans `config.env`, comme `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` pour la limite de fréquence des connexions : `npm start` le transmet à OneUptime, et un paramètre que vous ne définissez pas garde sa valeur par défaut.

La [Référence des paramètres](/docs/self-hosted/settings-reference) liste chaque paramètre, avec sa valeur par défaut et la valeur du chart Helm qui le définit.

`npm start` avertit quand un nom de `config.env` n'est lu par aucune partie de OneUptime, et nomme le paramètre que vous vouliez probablement dire :

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

Ce n'est qu'un avertissement : OneUptime démarre. `npm run doctor` dit la même chose, avec la correction. Les sondes et le Runner que Docker Compose démarre prennent leurs propres paramètres `GLOBAL_PROBE_1_...`, `GLOBAL_PROBE_2_...` et `GLOBAL_RUNNER_...` ; pour donner un autre paramètre à l'un d'eux, ajoutez-le à l'`environment` de ce service dans un `docker-compose.override.yml`.

### Définir le nom d'hôte

Ouvrez `config.env` et réglez `HOST` sur le nom de domaine ou l'adresse IP qu'on utilisera pour joindre OneUptime, sans `http://`. Ne gardez `localhost` que pour essayer OneUptime sur votre propre ordinateur. Une adresse IPv6 s'écrit entre crochets, comme dans une adresse web, suivie de son port s'il y en a un : `HOST=[2001:db8::1]:8080`.

```ini title="config.env"
HOST=oneuptime.example.com
```

### Démarrer OneUptime

:::tabs
@tab npm
```bash
npm start
```
@tab Docker CLI
```bash
sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
```
Avant le premier démarrage, remplacez vous-même les secrets factices, comme le montre [Générer des secrets aléatoires](#générer-des-secrets-aléatoires) : seul `npm start` le fait pour vous.

Un simple `docker compose` lit `.env`, pas `config.env`. Pour l'exécuter sans `WithConfig.sh`, reliez une fois l'un à l'autre : `ln -s config.env .env`. Il n'ajoute toujours pas la surcharge faible RAM (`ONEUPTIME_COMPOSE_OVERLAY=low-ram`), et les variables exportées par votre shell l'emportent sur celles de `.env`. Si vous dépendez de l'un ou de l'autre, utilisez `npm start` ou `sh Scripts/Install/WithConfig.sh docker compose ...`.
:::

`npm start` vérifie d'abord le serveur : Docker, la mémoire, l'espace disque, les ports qu'utilise OneUptime et `HOST`. Il s'arrête sur tout ce qui empêcherait OneUptime de fonctionner, et dit quoi changer. Il donne ensuite à chaque secret factice de `config.env` sa propre valeur aléatoire, démarre OneUptime et attend que chaque partie réponde. Le premier démarrage prend plusieurs minutes, le temps que Docker télécharge les images et que OneUptime crée ses bases de données. Il se termine par **OneUptime is up!** et l'adresse à ouvrir.

### Créer le premier compte

Ouvrez le lien d'inscription que `npm start` affiche après **OneUptime is up!**, comme `http://localhost/accounts/register?setup=...`, et inscrivez-vous. Le premier compte d'une nouvelle instance en devient l'administrateur principal, qui peut ouvrir l'Admin Dashboard à `/admin`. Seul un lien qui contient le jeton de configuration du serveur, `ONEUPTIME_SETUP_TOKEN` dans `config.env`, peut créer ce compte : une inscription sans lui est refusée, si bien que personne qui trouverait votre serveur avant vous ne peut s'en faire l'administrateur. `npm run status-check` affiche de nouveau le lien. Dès que le serveur a un compte, le jeton ne sert plus.

Pour créer le compte sans navigateur, définissez `ONEUPTIME_FIRST_ADMIN_EMAIL` et `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 à 100 caractères) dans `config.env` avant le premier démarrage : OneUptime crée le compte à son démarrage, et vous pouvez ensuite supprimer le mot de passe de `config.env`. Le programme d'installation de `https://oneuptime.com/install.sh` les demande.

Toute personne qui peut joindre la page peut s'inscrire après vous. Pour l'empêcher, ouvrez l'Admin Dashboard, allez dans **Paramètres > Authentification** et désactivez **Autoriser les inscriptions**. Les personnes que vous invitez dans un projet peuvent toujours créer leur compte. Pour que les inscriptions soient fermées dès le premier démarrage, définissez `DISABLE_SIGNUP=true` dans `config.env` avant celui-ci : OneUptime ne le lit qu'une fois, tant que le serveur est neuf, et c'est ensuite l'interrupteur qui décide.

Terminez ensuite la configuration du serveur à `/admin/setup`, où l'e-mail, les SMS et les appels se configurent et se testent : voir [Terminer la configuration du serveur](/docs/installation/self-hosting-guide#terminer-la-configuration-du-serveur).
:::

### Générer des secrets aléatoires

`config.example.env` livre chaque secret sous forme de secret factice, public sur GitHub. `npm start` donne à chacun sa propre valeur aléatoire avant de démarrer quoi que ce soit, et nomme les paramètres qu'il a remplis :

| Paramètre | Ce qu'il protège |
| --- | --- |
| `ONEUPTIME_SECRET` | Les appels entre les services de OneUptime. |
| `ENCRYPTION_SECRET` | Les secrets que OneUptime stocke, comme les jetons d'intégration et les mots de passe SMTP, et les jetons de connexion qu'il émet. |
| `DATABASE_PASSWORD`, `CLICKHOUSE_PASSWORD`, `VALKEY_PASSWORD` | Les trois stockages de données. |
| `REGISTER_PROBE_KEY` | L'enregistrement des sondes auprès de votre instance. |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` | Les sondes globales que Docker Compose peut exécuter (`probe-1` tourne par défaut). |
| `GLOBAL_RUNNER_KEY` | Le Runner global intégré, qui exécute les étapes JavaScript et les corrections de code par IA de tous les projets. |
| `ONEUPTIME_SETUP_TOKEN` | La création du premier compte d'un nouveau serveur, son administrateur : seul un lien d'inscription qui le contient le peut. Ne sert plus dès que le serveur a un compte. |

> [!IMPORTANT]
> Conservez les secrets une fois OneUptime démarré. PostgreSQL ne prend son mot de passe qu'à la création de sa base, et modifier `ENCRYPTION_SECRET` seul plus tard rend illisible toute valeur chiffrée avec l'ancien : changez-le plutôt avec `npm run rotate-encryption-secret`, qui chiffre de nouveau chaque valeur stockée avec la nouvelle clé. C'est pourquoi `npm start` ne définit `DATABASE_PASSWORD` et `ENCRYPTION_SECRET` que sur une nouvelle installation, avant que PostgreSQL ne crée sa base.

Avec la Docker CLI, rendez `config.env` accessible à vous seul et remplacez vous-même les secrets factices avant le premier démarrage :

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

La dernière commande affiche `0` : il ne reste aucun secret factice. La boucle utilise GNU `sed`, présent sur tout serveur Linux, et qui conserve le mode du fichier.

## Configurer HTTPS

OneUptime sert du HTTP simple jusqu'à ce que vous choisissiez l'une des trois façons d'ajouter HTTPS :

| | Laisser OneUptime obtenir un certificat | Utiliser votre propre certificat | Utiliser votre propre reverse proxy |
| --- | --- | --- | --- |
| **TLS se termine à** | L'`ingress` de OneUptime, avec un certificat Let's Encrypt gratuit qu'il renouvelle lui-même | L'`ingress` de OneUptime, avec un certificat que vous lui donnez : de votre propre autorité de certification, un wildcard, ou un certificat acheté | Votre proxy : Caddy, Nginx ou un répartiteur de charge |
| **Il vous faut** | Un nom de domaine public pointant vers le serveur, et les ports 80 et 443 joignables depuis internet | Un certificat pour votre domaine et sa clé privée | Un proxy, et un certificat pour votre domaine |
| **Paramètres** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Pages de statut sur des domaines personnalisés** | Fonctionnent sans configuration supplémentaire | Certificats gratuits avec `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, ou un certificat que vous téléversez pour chaque domaine | Votre proxy doit aussi servir ces domaines : voir [Domaines personnalisés derrière votre propre proxy](#domaines-personnalisés-derrière-votre-propre-proxy) |

Si vous placez des pages de statut ou des tableaux de bord sur des domaines personnalisés, laisser OneUptime gérer TLS est la configuration la plus simple : l'ingress commande et sert lui-même les certificats de ces domaines.

Avec `HTTP_PROTOCOL=https`, OneUptime construit des liens HTTPS, garde les cookies de connexion sur HTTPS et demande aux navigateurs de n'atteindre votre `HOST` qu'en HTTPS. Un navigateur s'y tient pendant un an, sur tous les ports de ce nom ; si `HOST` doit un jour répondre de nouveau en HTTP simple, définissez donc `HSTS_MAX_AGE_SECONDS=0` dans `config.env` quelque temps avant : les navigateurs oublient la règle à leur visite suivante.

### Laisser OneUptime obtenir un certificat

:::steps
#### Faire pointer votre domaine vers le serveur

Créez un enregistrement DNS `A` (ou `AAAA` pour IPv6) pour votre domaine, avec l'adresse IP publique du serveur comme valeur. Avec un enregistrement `AAAA`, activez aussi IPv6 pour OneUptime : voir [Adresses des visiteurs](#adresses-des-visiteurs).

#### Activer l'obtention de certificats

Définissez ces valeurs dans `config.env` :

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` doit être un nom de domaine : OneUptime ne peut pas obtenir de certificat pour une adresse IP ni pour `localhost`. Si `LETS_ENCRYPT_ACCOUNT_KEY` reste vide, OneUptime crée lui-même la clé de son compte Let's Encrypt et la conserve dans sa base de données, chiffrée avec `ENCRYPTION_SECRET`, si bien qu'une sauvegarde de la base la conserve aussi : `npm start` n'écrit aucune clé dans `config.env`. `LETS_ENCRYPT_NOTIFICATION_EMAIL` reçoit les avis de renouvellement de Let's Encrypt.

#### Redémarrer avec les nouveaux paramètres

```bash
npm start
```

#### Ouvrir votre instance en HTTPS

Ouvrez `https://oneuptime.example.com`. OneUptime commande le certificat au démarrage puis le vérifie toutes les heures, et le renouvelle quand il reste moins de 30 jours. Jusqu'à l'arrivée du premier certificat, généralement en quelques minutes, l'ingress sert un certificat auto-signé temporaire et votre navigateur vous avertit.
:::

### Commander les certificats auprès d'un autre serveur ACME, ou par DNS

OneUptime commande le certificat de `HOST` et ceux des domaines personnalisés à Let's Encrypt, qui vérifie chaque nom en s'y connectant sur le port 80 depuis internet. Des paramètres de `config.env` changent cela :

- **Un autre serveur ACME.** `ACME_DIRECTORY_URL` les commande à une autorité de certification à vous qui parle ACME, comme step-ca, HashiCorp Vault ou Active Directory Certificate Services, et qu'un serveur sans accès à internet peut joindre ; ou à une autorité publique qui demande une liaison de compte externe, comme ZeroSSL ou Sectigo.
- **Le nom de `HOST` par DNS (DNS-01).** `ACME_DNS_PROVIDER` prouve le nom de `HOST` avec l'enregistrement TXT `_acme-challenge.<HOST>`, que OneUptime ajoute par l'API de votre fournisseur DNS avant la vérification et supprime après, pour que le port 80 puisse rester fermé à internet. Cela fonctionne avec Cloudflare et Amazon Route 53. Les domaines personnalisés sont les noms de leurs propriétaires, dans des zones où OneUptime ne peut pas écrire : ils sont toujours vérifiés sur le port 80.

Définissez-les en plus des paramètres de [Laisser OneUptime obtenir un certificat](#laisser-oneuptime-obtenir-un-certificat), et redémarrez avec `npm start`. Un `config.env` antérieur à ces paramètres n'a pas leurs lignes : `npm run update` les ajoute.

#### Votre propre serveur ACME

Avec step-ca, par exemple, sur un réseau qu'internet n'atteint pas :

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime se connecte au serveur ACME en HTTPS : il doit donc faire confiance au certificat du serveur. Placez la racine de votre autorité de certification dans le fichier que nomme `TRUSTED_CA_CERTIFICATES_FILE` (voir [Faire confiance à votre propre autorité de certification](#faire-confiance-à-votre-propre-autorité-de-certification)). Sans elle, la commande du certificat échoue et le dit. Le serveur ACME vérifie ensuite le nom de `HOST` sur le port 80 du serveur, ou par DNS avec `ACME_DNS_PROVIDER`. Les navigateurs font confiance au certificat quand les appareils sur lesquels ils tournent font confiance à votre autorité de certification, et `npm run doctor` le vérifie aussi par rapport à ce fichier.

Pour un serveur ACME qui demande une liaison de compte externe, définissez l'ID de clé et la clé HMAC qu'il vous montre, ici ceux de ZeroSSL :

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime n'espace ses commandes pour rester dans les limites de débit de Let's Encrypt que lorsqu'il commande à Let's Encrypt. Un certificat qui vit moins de 90 jours, comme ceux de step-ca (24 heures sauf si vous le changez), est renouvelé, et signalé par **Santé OneUptime** et `npm run doctor`, à la même fraction de sa vie qu'un certificat de 90 jours : celui de `HOST` est renouvelé dans son dernier tiers, 8 heures avant l'expiration d'un certificat de 24 heures.

#### Prouver le nom de HOST par DNS

Avec Cloudflare, créez un jeton d'API dans **My Profile > API Tokens** avec les autorisations **Zone > Zone > Read** et **Zone > DNS > Edit** pour la zone qui contient `HOST` :

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

Avec Amazon Route 53, donnez la clé d'accès d'un utilisateur IAM :

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

Sur une instance EC2, laissez la clé d'accès vide pour utiliser plutôt le rôle du profil de l'instance, et réglez la limite de sauts des métadonnées de l'instance à 2, pour que les conteneurs les atteignent. L'utilisateur ou le rôle IAM a besoin de ces autorisations :

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "route53:ChangeResourceRecordSets",
      "Resource": "arn:aws:route53:::hostedzone/Z0123456789ABCDEFGHIJ"
    },
    {
      "Effect": "Allow",
      "Action": ["route53:GetChange", "route53:ListHostedZonesByName"],
      "Resource": "*"
    }
  ]
}
```

OneUptime attend que Route 53 serve l'enregistrement sur tous ses serveurs de noms avant que le serveur ACME ne le vérifie. Quand une commande de certificat échoue, **Santé OneUptime** dans l'Admin Dashboard dit pourquoi, comme l'a répondu le fournisseur DNS : un jeton ou une clé qu'il n'accepte pas, une autorisation manquante, ou aucune zone qui contient `HOST`. Un enregistrement que OneUptime ne peut pas supprimer après une commande ne fait aucun mal : le journal le nomme, et vous pouvez le supprimer à la main.

### Utiliser votre propre certificat

L'ingress de OneUptime sert `HOST` en HTTPS avec un certificat que vous avez déjà : un certificat émis par votre propre autorité de certification, un certificat wildcard, ou un certificat acheté. Aucun proxy ne se place devant, et rien n'est commandé à Let's Encrypt.

:::steps
#### Mettre le certificat dans le dossier certs

Copiez le certificat, suivi de sa chaîne, et sa clé privée dans le dossier `certs` du dossier OneUptime, et réservez la clé à son propriétaire :

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Les deux fichiers sont au format PEM. Le fichier du certificat commence par `-----BEGIN CERTIFICATE-----` : le certificat de votre domaine d'abord, puis les certificats des autorités qui l'ont émis, comme les contient `fullchain.pem`. Le fichier de la clé commence par `-----BEGIN PRIVATE KEY-----`, ou une ligne semblable, et n'a pas de phrase secrète, que l'ingress ne peut pas saisir : `openssl pkey -in key.pem -out key-without-passphrase.pem` l'écrit sans phrase secrète. Un fichier `.pfx` ou `.p12` donne les deux avec `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` et `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git laisse vos fichiers du dossier `certs` tels quels.

#### Nommer les fichiers dans config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

Le certificat doit couvrir `HOST` : son nom, ou un wildcard comme `*.example.com`. Les deux chemins commencent par `./certs/` : Docker Compose monte ce dossier, en lecture seule, dans l'ingress, et aucun autre dossier de ce serveur. Un `config.env` antérieur à ces paramètres n'a pas leurs lignes : `npm run update` les ajoute.

#### Redémarrer avec les nouveaux paramètres de certificat

```bash
npm start
```

`npm start` vérifie d'abord les fichiers, comme le fait l'ingress. Il s'arrête quand un fichier manque, quand la clé n'est pas celle du certificat, quand le certificat ne couvre pas `HOST`, a expiré ou vient après sa chaîne, et quand `PROVISION_SSL=true` commanderait en plus un autre certificat pour `HOST`. Il dit quoi changer, et avec quel certificat `HOST` est servi quand rien ne va mal. `npm run doctor` dit la même chose.

#### Ouvrir votre instance et voir votre certificat

Ouvrez `https://oneuptime.example.com`. Votre navigateur montre votre certificat.
:::

Pour renouveler le certificat, copiez les nouveaux fichiers par-dessus les anciens, sous les mêmes noms. L'ingress les relit chaque minute et sert le nouveau certificat en une minute ou deux, sans redémarrage. Il ne sert qu'une paire qui passe ses vérifications : un certificat renouvelé avec l'ancienne clé, par exemple, n'est pas servi. L'ingress garde alors le certificat qu'il a et dit pourquoi dans son journal, `docker compose logs ingress`.

**Santé OneUptime** dans l'Admin Dashboard avertit 14 jours avant l'expiration du certificat avec lequel `HOST` est servi, et envoie un e-mail aux administrateurs du serveur. Elle indique aussi quand l'ingress sert son certificat temporaire à la place, ce qui arrive quand il n'a jamais pu servir le vôtre, et où regarder.

Le [démarrage rapide autonome](#démarrage-rapide-autonome-sans-clonage-sans-nodejs) monte de la même façon dans son ingress le dossier `certs` à côté de `compose.quickstart.yml` : copiez-y les fichiers, mettez les mêmes lignes dans son `.env` et lancez `docker compose -f compose.quickstart.yml up -d`. Si le dossier n'existe pas, Docker le crée quand le démarrage rapide démarre, avec root pour propriétaire sous Linux : créez-le vous-même avant, avec `mkdir certs`, pour y copier des fichiers sans `sudo`. Le démarrage rapide n'a pas de `npm start` qui vérifie les fichiers : quand son ingress ne les sert pas, `docker compose -f compose.quickstart.yml logs ingress` dit pourquoi.

### Utiliser votre propre reverse proxy

Ces étapes font tourner le proxy sur le même serveur que OneUptime. Si votre proxy tourne sur une autre machine, sautez la première étape, pointez le proxy vers le port 80 de ce serveur et, avec le pare-feu de votre fournisseur cloud, ne laissez que le proxy joindre les ports 80 et 443 : un visiteur qui joint OneUptime sans passer par le proxy peut choisir l'adresse sous laquelle OneUptime le compte.

:::steps
#### Déplacer l'ingress hors des ports 80 et 443

Le proxy a besoin des ports 80 et 443 : déplacez donc l'ingress sur d'autres ports, publiés uniquement sur l'adresse de bouclage `127.0.0.1` de ce serveur, pour que les visiteurs ne joignent OneUptime qu'à travers votre proxy :

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

La dernière ligne garde aussi le port de l'OTLP sur gRPC sur l'adresse de bouclage, où [votre proxy peut le joindre](#via-votre-propre-proxy).

La sonde utilise le réseau de l'hôte et joint OneUptime via `http://localhost`. `npm start` la déplace sur le nouveau port de l'ingress, `http://localhost:8080`, et l'indique.

#### Indiquer à OneUptime qu'il est derrière un proxy

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` fait utiliser HTTPS aux liens que OneUptime construit. `TRUSTED_PROXY_HOPS=2` compte votre proxy et l'ingress de OneUptime, pour que OneUptime lise l'adresse réelle du visiteur pour les listes d'IP autorisées et les limites de débit. Ajoutez-en un pour chaque proxy supplémentaire qui complète `X-Forwarded-For`, comme un CDN ou un équilibreur de charge.

#### Redémarrer OneUptime sur les nouveaux ports

```bash
npm start
```

`npm start` vérifie OneUptime là où l'ingress écoute désormais, `127.0.0.1:8080`, et se termine par **OneUptime is up!**

Seul ce serveur joint désormais l'ingress. L'ingress achemine les requêtes selon le nom d'hôte : seuls `HOST` et `localhost` atteignent toute l'application, et tout autre nom, l'adresse `127.0.0.1` comprise, est traité comme un domaine de page de statut. Votre proxy transmet donc `HOST`, le nom demandé par le navigateur, la sonde appelle `http://localhost:8080`, et la vérification qui termine `npm start`, comme `npm run doctor`, se connecte à `127.0.0.1:8080` avec le nom d'hôte `localhost:8080`.

#### Configurer le proxy

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy obtient et renouvelle le certificat lui-même, redirige HTTP vers HTTPS et laisse passer les connexions WebSocket. Rechargez Caddy après avoir modifié le fichier, par exemple avec `sudo systemctl reload caddy`.

`config.env` garde les paramètres des étapes ci-dessus : `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` et `TRUSTED_PROXY_HOPS=2`, qui compte Caddy et l'ingress. `npm run doctor -- --all` indique alors `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    listen [::]:80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
    server_name oneuptime.example.com;

    ssl_certificate     /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/oneuptime.example.com/privkey.pem;

    # The limits OneUptime's own ingress uses.
    client_max_body_size 50M;
    proxy_read_timeout 300s;
    proxy_send_timeout 300s;

    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $oneuptime_connection_upgrade;

    location / {
        proxy_pass http://127.0.0.1:8080;
    }

    # OpenTelemetry over gRPC.
    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
    }
}
```
Les chemins des certificats sont ceux où Certbot place un certificat Let's Encrypt ; utilisez les chemins de votre propre certificat s'il vient d'ailleurs. Vérifiez le fichier et rechargez Nginx avec `sudo nginx -t && sudo systemctl reload nginx`.

Sur Red Hat Enterprise Linux, les systèmes qui en sont issus comme Rocky Linux et AlmaLinux, et Fedora, SELinux ne laisse pas Nginx se connecter à OneUptime, et les visiteurs reçoivent **502 Bad Gateway** jusqu'à ce que vous exécutiez `sudo setsebool -P httpd_can_network_connect on`.

`config.env` garde les paramètres des étapes ci-dessus : `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` et `TRUSTED_PROXY_HOPS=2`, qui compte Nginx et l'ingress. `npm run doctor -- --all` indique alors `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Exécutez Traefik sur ce serveur en tant que service, ou dans un conteneur avec `network_mode: host`, pour qu'il joigne `127.0.0.1:8080`. Sa configuration statique nomme les points d'entrée, un résolveur de certificats et un délai de lecture plus long, et un fichier de configuration dynamique envoie `HOST` à OneUptime :

```yaml title="/etc/traefik/traefik.yml"
entryPoints:
  web:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: websecure
          scheme: https
  websecure:
    address: ":443"
    transport:
      respondingTimeouts:
        readTimeout: 300s

certificatesResolvers:
  letsencrypt:
    acme:
      email: ops@example.com
      storage: /etc/traefik/acme.json
      httpChallenge:
        entryPoint: web

providers:
  file:
    directory: /etc/traefik/dynamic
```

```yaml title="/etc/traefik/dynamic/oneuptime.yml"
http:
  routers:
    oneuptime:
      rule: Host(`oneuptime.example.com`)
      entryPoints:
        - websecure
      service: oneuptime
      tls:
        certResolver: letsencrypt
  services:
    oneuptime:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8080
```
Traefik obtient et renouvelle le certificat lui-même, transmet le nom d'hôte, définit `X-Forwarded-Proto` et `X-Forwarded-For` à la place de ceux qu'envoie un visiteur, et laisse passer les connexions WebSocket et les flux MCP. À partir de Traefik 3, il met fin à une requête qu'il n'a pas lue en 60 secondes, comme un long téléversement : `readTimeout` lui donne les 300 secondes de l'ingress de OneUptime. Il ne limite aucun corps de requête, et l'ingress de OneUptime refuse ceux de plus de 50 Mo. Redémarrez Traefik après avoir modifié sa configuration statique ; il relit le fichier dynamique de lui-même.

Des labels Docker sur l'ingress de OneUptime peuvent remplacer le fichier dynamique. Pour cela, indiquez Docker comme fournisseur dans la configuration statique à la place de `file`, et montez `/var/run/docker.sock` dans Traefik quand il s'exécute dans un conteneur :

```yaml title="/etc/traefik/traefik.yml"
providers:
  docker:
    exposedByDefault: false
```

Créez `docker-compose.override.yml` à côté de `docker-compose.yml`, ou complétez celui que vous avez ; `npm start` et `npm run update` le lisent :

```yaml title="docker-compose.override.yml"
services:
  ingress:
    labels:
      - traefik.enable=true
      - traefik.http.routers.oneuptime.rule=Host(`oneuptime.example.com`)
      - traefik.http.routers.oneuptime.entrypoints=websecure
      - traefik.http.routers.oneuptime.tls.certresolver=letsencrypt
      - traefik.http.services.oneuptime.loadbalancer.server.port=7849
```

Exécutez ensuite `npm start`. Les points d'entrée, le résolveur de certificats et le délai de lecture restent dans la configuration statique, car les labels ne peuvent pas les définir. `7849` est le port sur lequel l'ingress reçoit le HTTP dans son conteneur.

Avec le proxy de Cloudflare devant Traefik aussi, listez les adresses de Cloudflare sous `forwardedHeaders.trustedIPs` du point d'entrée, pour que Traefik garde l'adresse du visiteur qu'envoie Cloudflare, et définissez `TRUSTED_PROXY_HOPS=3` : Cloudflare, Traefik et l'ingress.

`config.env` garde les paramètres des étapes ci-dessus : `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` et `TRUSTED_PROXY_HOPS=2`, qui compte Traefik et l'ingress. `npm run doctor -- --all` indique alors `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy lit le certificat, suivi de sa chaîne, et sa clé dans un seul fichier : `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Gardez la section `global` de `/etc/haproxy/haproxy.cfg`, et placez après elle ces sections, à la place du reste :

```text title="/etc/haproxy/haproxy.cfg"
defaults
    mode http
    option forwardfor
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    # WebSocket connections stay open this long while quiet.
    timeout tunnel  1h

frontend oneuptime_http
    bind :::80 v4v6
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :::443 v4v6 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
`:::443 v4v6` accepte les visiteurs en IPv6 et en IPv4. HAProxy transmet le nom d'hôte tel que le navigateur l'a envoyé, `option forwardfor` ajoute l'adresse du visiteur à `X-Forwarded-For`, et `timeout tunnel` garde ouvertes les connexions WebSocket tant qu'elles sont silencieuses. Il ne limite aucun corps de requête, et l'ingress de OneUptime refuse ceux de plus de 50 Mo. Vérifiez le fichier et rechargez HAProxy avec `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` garde les paramètres des étapes ci-dessus : `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` et `TRUSTED_PROXY_HOPS=2`, qui compte HAProxy et l'ingress. `npm run doctor -- --all` indique alors `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
Sur Debian et Ubuntu, activez les modules dont le site a besoin :

```bash
sudo a2enmod ssl http2 proxy proxy_http headers
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com
    Protocols h2 http/1.1

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # Some page addresses hold a name with a slash in it, such as qemu%2F100.
    AllowEncodedSlashes NoDecode

    # Everything goes to OneUptime, WebSocket connections included.
    ProxyPass        / http://127.0.0.1:8080/ nocanon upgrade=websocket
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache ajoute lui-même l'adresse du visiteur à `X-Forwarded-For`. `upgrade=websocket` demande Apache 2.4.47 ou une version ultérieure. Les chemins des certificats sont ceux où Certbot place un certificat Let's Encrypt ; utilisez les chemins de votre propre certificat s'il vient d'ailleurs. Activez le site et rechargez Apache avec `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

Sur Red Hat Enterprise Linux, les systèmes qui en sont issus comme Rocky Linux et AlmaLinux, et Fedora, SELinux ne laisse pas Apache se connecter à OneUptime, et les visiteurs reçoivent **503 Service Unavailable** jusqu'à ce que vous exécutiez `sudo setsebool -P httpd_can_network_connect on`.

`config.env` garde les paramètres des étapes ci-dessus : `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` et `TRUSTED_PROXY_HOPS=2`, qui compte Apache et l'ingress. `npm run doctor -- --all` indique alors `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare termine TLS à sa périphérie, et `cloudflared` sur ce serveur amène chaque requête à l'ingress : aucun port de ce serveur n'a donc besoin d'être ouvert à internet. Créez le tunnel avec `cloudflared tunnel create oneuptime`, qui écrit son fichier d'identifiants, et faites pointer `HOST` vers lui avec `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Déplacez ensuite le fichier d'identifiants dans `/etc/cloudflared`, et envoyez `HOST` à l'ingress :

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Exécutez `cloudflared` sur ce serveur en tant que service, ou dans un conteneur avec `network_mode: host`, pour qu'il joigne `localhost:8080`, et redémarrez-le après avoir modifié le fichier. Dans un tunnel que vous gérez plutôt depuis le tableau de bord de Cloudflare, acheminez-y `HOST` vers le service `http://localhost:8080`.

Cloudflare transmet le nom d'hôte, envoie `X-Forwarded-Proto`, ajoute l'adresse du visiteur à `X-Forwarded-For`, et laisse passer les connexions WebSocket. Il met fin à une requête avec l'erreur 524 quand OneUptime met plus de 100 secondes à y répondre, là où l'ingress de OneUptime lui-même attend 300 secondes. Il accepte des corps de requête jusqu'à 100 Mo avec ses offres Free et Pro, plus que les 50 Mo qu'accepte l'ingress de OneUptime.

Cloudflare ne transmet que les noms qu'il sert : les pages de statut, les tableaux de bord et les formulaires sur leurs propres domaines n'atteignent le tunnel qu'en tant que zones de votre compte Cloudflare, chacune acheminée vers le tunnel par une règle à elle placée au-dessus de la dernière, ou en tant que noms d'hôte personnalisés de Cloudflare for SaaS.

`config.env` garde les paramètres des étapes ci-dessus : `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` et `TRUSTED_PROXY_HOPS=2`, qui compte Cloudflare et l'ingress, car `cloudflared` n'ajoute aucune adresse à `X-Forwarded-For`. `npm run doctor -- --all` indique alors `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
Un Application Load Balancer termine TLS avec un certificat d'AWS Certificate Manager, et transmet chaque requête au port 80 de ce serveur. Comme pour tout proxy sur une autre machine, sautez la première étape ci-dessus : l'ingress reste sur les ports 80 et 443, et seul le groupe de sécurité de l'équilibreur de charge peut les joindre. Configurez l'équilibreur de charge avec :

- Un groupe cible avec le protocole `HTTP` et le port `80`, ce serveur comme cible, et des vérifications de l'état sur le chemin `/status/live`, auquel OneUptime répond quel que soit le nom d'hôte.
- Un écouteur `HTTPS` sur le port 443, avec votre certificat, qui transmet au groupe cible, et un écouteur `HTTP` sur le port 80 qui redirige vers HTTPS.
- Un délai d'inactivité de 300 secondes dans les attributs de l'équilibreur de charge, au lieu de 60, aussi long que l'attente de l'ingress de OneUptime pour ses réponses les plus lentes.

L'équilibreur de charge transmet le nom d'hôte, envoie `X-Forwarded-Proto`, ajoute l'adresse du visiteur à `X-Forwarded-For`, et laisse passer les connexions WebSocket. Il ne limite aucun corps de requête, et l'ingress de OneUptime refuse ceux de plus de 50 Mo.

`config.env` garde les paramètres de l'étape qui indique à OneUptime qu'il est derrière un proxy : `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` et `TRUSTED_PROXY_HOPS=2`, qui compte l'équilibreur de charge et l'ingress. `npm run doctor -- --all` indique alors `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Chacun d'eux envoie `X-Forwarded-Proto`, qui indique à OneUptime qu'un visiteur est venu en HTTPS. Tout autre proxy doit l'envoyer aussi, sans quoi les cookies de connexion des pages de statut et des tableaux de bord sur vos domaines personnalisés ne sont pas conservés en HTTPS.

#### Ouvrir votre instance via le proxy

Ouvrez `https://oneuptime.example.com`. Vous devriez voir la page de connexion de OneUptime, servie avec le certificat de votre proxy.
:::

> [!NOTE]
> OpenTelemetry atteint aussi OneUptime à travers votre proxy : sur HTTP à `/otlp`, et sur gRPC, comme l'explique [Via votre propre proxy](#via-votre-propre-proxy).

### Laisser passer les sondes, les agents et la CLI à travers un pare-feu

Un pare-feu applicatif web devant OneUptime, comme celui de Cloudflare ou AWS WAF, peut refuser les requêtes qui ne viennent pas d'un navigateur. Les programmes de OneUptime donnent leur nom dans l'en-tête `User-Agent` de chaque requête : vous pouvez donc écrire une règle qui les laisse passer :

| Programme | `User-Agent` |
| --- | --- |
| [Sondes](/docs/probe/custom-probe) | `OneUptime-Probe/19.0.0` |
| Agents sur vos [serveurs](/docs/monitor/server-monitor), [hôtes Docker](/docs/telemetry/docker-host) et [clusters Kubernetes](/docs/telemetry/kubernetes-agent) | `OneUptime-Agent/19.0.0` |
| L'agent IA pour Kubernetes | `oneuptime-kubernetes-ai-agent/19.0.0` |
| Les autres [agents IA pour l'infrastructure](/docs/ai/infrastructure-ai-agents) | `oneuptime-resource-ai-agent/19.0.0` |
| [Runners](/docs/runbooks/agents) | `OneUptime-Runner/19.0.0` |
| La [CLI](/docs/cli/index) | `OneUptime-CLI/19.0.0` |
| Le [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) | `OneUptime-SipVoiceGateway/19.0.0` |
| `npm run doctor`, `oneuptime backup-check-in` | `OneUptime/19.0.0` |

Comparez chaque nom jusqu'à sa barre oblique : la version qui la suit change à chaque publication. N'importe qui peut envoyer ces noms : que la règle n'évite donc que les contrôles de robots et de navigateurs ; OneUptime vérifie lui-même la clé de chaque programme. Les OpenTelemetry Collectors et les SDK envoient leurs propres noms, et ce qu'une sonde [transmet pour d'autres systèmes](/docs/probe/incoming-request-ingress) garde le `User-Agent` de son expéditeur.

### Domaines personnalisés derrière votre propre proxy

Les pages de statut, les tableaux de bord et les formulaires sur leurs propres domaines atteignent eux aussi OneUptime à travers votre proxy : le proxy doit donc servir chacun de ces domaines en HTTPS. Deux configurations le font sans rien changer au proxy quand quelqu'un ajoute un domaine, et seulement pour un domaine dont OneUptime a vérifié l'enregistrement CNAME :

| | Caddy commande les certificats | HAProxy transmet les domaines à OneUptime |
| --- | --- | --- |
| **Qui commande le certificat d'un domaine** | Caddy, la première fois que quelqu'un ouvre le domaine | OneUptime, à Let's Encrypt, une fois le domaine vérifié |
| **Le certificat de HOST** | Celui de Caddy | Celui de votre proxy |
| **Paramètres** | Ceux des étapes ci-dessus | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx ne fait ni l'un ni l'autre : il ne commande aucun certificat, et tant qu'il termine TLS pour `HOST`, il ne peut pas aussi transmettre d'autres noms tels quels tout en nommant chaque visiteur à OneUptime. Derrière Nginx, téléversez pour chaque domaine un certificat sous **Plus de champs**, ou placez plutôt Caddy ou HAProxy devant OneUptime.

#### Laisser Caddy commander les certificats

Avant de commander un certificat pour un nom qui n'en a pas encore, Caddy interroge OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` répond `200` pour le domaine d'une page de statut, d'un tableau de bord ou d'un formulaire dont OneUptime a vérifié l'enregistrement CNAME, et `404` pour tout autre nom : personne ne peut donc faire commander à Caddy des certificats pour des noms de son choix. Remplacez le Caddyfile des étapes ci-dessus par :

```text title="Caddyfile"
{
	on_demand_tls {
		ask http://localhost:8080/status-page-api/custom-domain-allowed
	}
}

oneuptime.example.com {
	reverse_proxy localhost:8080
}

https:// {
	tls {
		on_demand
	}
	reverse_proxy localhost:8080
}
```

Rechargez Caddy, par exemple avec `sudo systemctl reload caddy`. `config.env` garde les paramètres des étapes ci-dessus, `TRUSTED_PROXY_HOPS=2` compris : Caddy remplace tout `X-Forwarded-For` qu'envoie un visiteur par l'adresse qu'il voit.

La première visite d'un domaine tout juste vérifié attend quelques secondes, le temps que Caddy commande son certificat. Un domaine vérifié dans la dernière minute peut répondre `404` jusqu'à la fin de cette minute, car OneUptime garde chaque réponse une minute. Caddy transmet chaque nom tel que le navigateur l'a envoyé : OneUptime sert donc la page de statut, le tableau de bord ou le formulaire de ce domaine.

#### Transmettre les domaines à OneUptime avec HAProxy

Ici, HAProxy termine TLS pour `HOST` avec son propre certificat, et transmet tout autre nom tel quel à l'ingress de OneUptime, qui commande le certificat de chaque domaine à Let's Encrypt et le sert, comme il le fait sans proxy devant lui. Une connexion transmise telle quelle n'a pas de `X-Forwarded-For` auquel le proxy puisse ajouter le visiteur : HAProxy nomme donc plutôt chaque visiteur avec le protocole PROXY, sur chaque connexion qu'il ouvre vers l'ingress, celles de `HOST` comprises. L'ingress ajoute alors la seule entrée `X-Forwarded-For` que compte OneUptime, et `TRUSTED_PROXY_HOPS` revient donc à `1`.

L'ingress voit arriver les connexions de HAProxy depuis la passerelle du réseau Docker de OneUptime. Affichez son adresse :

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Mettez-la dans `config.env`, à la place de `172.18.0.1`, à côté des paramètres des étapes ci-dessus :

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy lit le certificat de `HOST`, suivi de sa chaîne, et sa clé dans un seul fichier : `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :::80 v4v6
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :::443 v4v6
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host abns@oneuptime_host send-proxy-v2

frontend oneuptime_host
    bind abns@oneuptime_host accept-proxy ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    mode http
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime_ingress_http

backend oneuptime_ingress_http
    mode http
    server ingress 127.0.0.1:8080 send-proxy-v2

backend oneuptime_ingress_tls
    mode tcp
    server ingress 127.0.0.1:8443 send-proxy-v2
```

Vérifiez le fichier et rechargez HAProxy avec `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, puis exécutez `npm start`. Sur les ports 8080 et 8443, l'ingress n'accepte désormais que les connexions qui commencent par le protocole PROXY, et `npm start`, `npm run doctor` et la sonde fournie le joignent plutôt sur `127.0.0.1:7848` (voir [Derrière un équilibreur de charge qui envoie le protocole PROXY](#derrière-un-équilibreur-de-charge-qui-envoie-le-protocole-proxy)).

`npm run doctor -- --all` indique alors `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` Un domaine personnalisé est servi avec son propre certificat Let's Encrypt dans les 15 minutes qui suivent sa vérification : sa colonne Statut indique quand.

## Envoyer l'OTLP sur gRPC

L'ingress accepte l'OTLP sur gRPC sans TLS sur le port 4317 du serveur, celui par défaut d'OpenTelemetry, là où `ONEUPTIME_OTLP_GRPC_PORT` dans `config.env` le publie. Faites pointer un exportateur vers `oneuptime.example.com:4317` avec TLS désactivé, et envoyez votre clé d'ingestion dans l'en-tête `x-oneuptime-token`. Dans un OpenTelemetry Collector :

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Sans TLS, n'importe qui sur le réseau entre l'exportateur et OneUptime peut lire la clé d'ingestion et la télémétrie : utilisez donc le port 4317 sur un réseau de confiance. Par internet, envoyez le gRPC sur TLS : au port 443 quand OneUptime sert lui-même son adresse en HTTPS, avec un certificat Let's Encrypt (`PROVISION_SSL=true`) ou [le vôtre](#utiliser-votre-propre-certificat) (`SSL_CERTIFICATE_FILE`), ou à travers votre propre proxy.

### Via votre propre proxy

Votre proxy termine TLS, les exportateurs envoient donc à `oneuptime.example.com:443` sur TLS, sans `insecure: true`. Configurés comme le montre [Utiliser votre propre reverse proxy](#utiliser-votre-propre-reverse-proxy), Caddy, Traefik, HAProxy et Apache transmettent le gRPC avec tout le reste. Nginx ne transmet pas les trailers par défaut, et c'est là que le gRPC indique si OneUptime a pris la télémétrie ; sa configuration envoie donc le gRPC au port 4317, en HTTP/2 sans TLS.

Tout autre proxy doit accepter le HTTP/2 des exportateurs, et soit transmettre les trailers, soit envoyer lui aussi au port 4317 les chemins qui commencent par `/opentelemetry.proto.collector.`. Avec le proxy sur une autre machine, c'est le port 4317 de ce serveur plutôt que `127.0.0.1:4317` : ne laissez que le proxy le joindre.

### Fermer le port

Laissez le paramètre vide dans `config.env`, et exécutez `npm start` :

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

L'OTLP sur HTTP continue de fonctionner sur `ONEUPTIME_HTTP_PORT`. Un `config.env` antérieur à ce paramètre n'a pas de ligne pour lui : le port reste donc fermé jusqu'à ce que `npm run update` ajoute la ligne. `NGINX_HTTP2=off` désactive aussi le gRPC sur ce port.

`npm run doctor` envoie au port un appel sans clé, comme le ferait un exportateur, et indique si OneUptime y répond.

## Adresses des visiteurs

OneUptime compte chaque visiteur selon l'adresse depuis laquelle il se connecte : les limites de connexion, les autres limites par adresse et les listes d'IP autorisées des pages de statut et des tableaux de bord la lisent toutes. Trois configurations ont besoin d'un réglage pour que cette adresse soit bien celle du visiteur :

| Configuration | Réglage |
| --- | --- |
| Des personnes joignent OneUptime en IPv6, par exemple via un enregistrement `AAAA` | IPv6 sur le réseau de OneUptime, dans `docker-compose.override.yml` |
| Votre propre reverse proxy est placé devant OneUptime | `TRUSTED_PROXY_HOPS=2`, avec l'ingress publié sur `127.0.0.1` (voir [Utiliser votre propre reverse proxy](#utiliser-votre-propre-reverse-proxy)) |
| Un équilibreur de charge qui termine lui-même chaque connexion est placé devant : celui de DigitalOcean, celui de Hetzner, un Linode NodeBalancer, un AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true`, avec les adresses de l'équilibreur de charge (voir [Derrière un équilibreur de charge qui envoie le protocole PROXY](#derrière-un-équilibreur-de-charge-qui-envoie-le-protocole-proxy)) |

Sans IPv6 sur le réseau de OneUptime, Docker transmet chaque visiteur qui arrive en IPv6 à OneUptime depuis une adresse à lui, et OneUptime les compte tous comme un seul visiteur : les échecs de connexion d'une personne peuvent bloquer les autres. Activer IPv6 demande Docker Engine 27 ou plus récent (`docker version` affiche la vôtre).

:::steps
### Activer IPv6

Créez `docker-compose.override.yml` à côté de `docker-compose.yml`, ou complétez celui que vous avez ; `npm start` et `npm run update` le lisent :

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### Redémarrer OneUptime

```bash
npm stop
npm start
```

OneUptime s'arrête, puis redémarre avec IPv6 sur son réseau. Vos données sont conservées. Docker ne peut pas supprimer un réseau auquel un conteneur à vous est encore rattaché, comme un reverse proxy : détachez-le d'abord du réseau de OneUptime, et rattachez-le ensuite. Si `npm start` s'arrête sur `has active endpoints`, détachez-le, puis relancez `npm stop` et `npm start`.

### Vérifier le réseau

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

La commande affiche `"EnableIPv6": true,`.
:::

### Derrière un équilibreur de charge qui envoie le protocole PROXY

Un équilibreur de charge qui termine lui-même chaque connexion transmet chaque visiteur à OneUptime depuis sa propre adresse : OneUptime les compte donc tous comme un seul visiteur. La plupart de ces équilibreurs de charge peuvent envoyer le protocole PROXY, qui nomme le visiteur au début de chaque connexion : dans les paramètres des équilibreurs de charge de DigitalOcean et de Hetzner, c'est un interrupteur appelé **Proxy Protocol**, et sur un Linode NodeBalancer, le **Proxy Protocol** de la configuration de chaque port.

Activez-le sur l'équilibreur de charge et dans `config.env` en même temps. Une fois activé, l'ingress n'accepte que les connexions qui commencent par le protocole PROXY là où `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` et `ONEUPTIME_OTLP_GRPC_PORT` le publient, et rejette toutes les autres :

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` sont les adresses depuis lesquelles l'équilibreur de charge se connecte à ce serveur, séparées par des virgules : la plage de son réseau privé, ou ses propres adresses. OneUptime ne prend l'adresse du visiteur dans le protocole PROXY que sur les connexions qui en viennent, et une connexion venue d'ailleurs garde sa propre adresse. Exécutez ensuite `npm start`, qui s'arrête si l'interrupteur est activé sans adresse.

Ne laissez rien d'autre que l'équilibreur de charge joindre ces ports, avec le pare-feu de votre fournisseur cloud : quiconque les joint depuis une adresse de confiance peut se faire passer pour n'importe quelle adresse.

Les requêtes propres à ce serveur, celles des sondes intégrées, de la vérification qui termine `npm start` et de `npm run doctor`, vont vers `127.0.0.1:7848`, où l'ingress les accepte sans le protocole PROXY tant qu'il est activé ; `npm start` y fait pointer les sondes, et l'indique. Gardez `TRUSTED_PROXY_HOPS` tel quel : un équilibreur de charge qui envoie le protocole PROXY n'ajoute aucun `X-Forwarded-For`.

Le [démarrage rapide autonome](#démarrage-rapide-autonome-sans-clonage-sans-nodejs) prend les deux paramètres dans son `.env`. Sa sonde joint l'ingress par son nom sur le réseau propre au démarrage rapide : faites-la donc pointer là aussi vers le port qui accepte les requêtes sans le protocole PROXY, avec `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` dans le même `.env`. Sinon, elle s'affiche avec le statut Déconnecté et n'exécute aucun moniteur.

Pour le désactiver, videz `INGRESS_PROXY_PROTOCOL` dans `config.env`, désactivez-le sur l'équilibreur de charge, et exécutez `npm start`.

Quand plusieurs personnes se connectent depuis une même adresse de réseau privé, la page **Santé OneUptime** de l'Admin Dashboard le signale, avec le réglage qui change cela.

## Derrière un proxy sortant

Quand ce serveur n'atteint Internet qu'à travers un proxy, trois parties de OneUptime en ont besoin. Chacune le prend à un endroit qui lui est propre :

| Ce qui atteint Internet | Où son proxy est défini |
| --- | --- |
| L'application et le Runner global de OneUptime, et le worker, le worker critique et le telemetry writer de la surcharge montée en charge : les fournisseurs d'e-mail et de SMS, Slack, Microsoft Teams, les webhooks, les fournisseurs LLM et Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` et `NO_PROXY` dans `config.env` |
| La sonde, pour les sites qu'elle surveille | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` et `GLOBAL_PROBE_1_NO_PROXY` dans `config.env` |
| Docker, quand il tire les images de OneUptime | Le propre proxy du démon Docker |

Avant de tirer quoi que ce soit, `npm start` avertit quand un proxy est défini mais que le démon Docker n'en a aucun, et quand votre shell a un proxy que `config.env` ne nomme pas.

:::steps
### Définir le proxy dans config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

Un nom d'utilisateur et un mot de passe vont dans l'URL, encodés en pourcentage : `http://user:p%40ss@proxy.corp.example:3128` pour le mot de passe `p@ss`. Nommez le proxy par une adresse que les conteneurs joignent. Dans un conteneur, `127.0.0.1` et `localhost` désignent le conteneur lui-même, pas ce serveur.

Les services propres à OneUptime sont toujours joints directement. `NO_PROXY` nomme les autres hôtes à joindre directement, séparés par des virgules : un nom, un suffixe comme `.corp.example`, ou une plage comme `10.0.0.0/8`. Un `config.env` antérieur à ces lignes ne les contient pas : `npm run update` les ajoute.

### Donner le proxy au démon Docker

Sous Linux, ouvrez un fichier drop-in pour le service de Docker :

```bash
sudo systemctl edit docker
```

Ajoutez ces lignes et enregistrez :

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Redémarrez Docker. Les conteneurs de OneUptime s'arrêtent pendant son redémarrage :

```bash
sudo systemctl restart docker
```

`docker info` affiche maintenant le proxy comme `HTTP Proxy` et `HTTPS Proxy`. Sur Docker Desktop, définissez-le plutôt dans les propres paramètres de Docker Desktop, sous Resources, puis Proxies.

### Démarrer OneUptime avec le proxy

```bash
npm start
```

Les conteneurs sont recréés avec le proxy. `docker compose restart` ne relit pas `config.env`.
:::

Pour voir ce qu'utilise le serveur, ouvrez le paquet de support dans l'Admin Dashboard. Son `outboundProxy` nomme le proxy par son hôte et son port, jamais par son nom d'utilisateur ou son mot de passe, et liste les hôtes joints directement quoi que dise `NO_PROXY`. Voir [Accès au réseau privé](/docs/self-hosted/private-network-access#derrière-un-proxy-sortant) pour savoir quelles connexions utilisent le proxy.

## Faire confiance à votre propre autorité de certification

OneUptime fait confiance aux autorités de certification publiques. Un serveur dont le certificat a été signé par votre propre autorité de certification est refusé tant que OneUptime ne fait pas aussi confiance à cette autorité : un relais SMTP, un fournisseur SSO, un webhook, un site que vous surveillez, ou un proxy qui inspecte le TLS. Un seul paramètre fait que chaque partie de OneUptime lui fait confiance.

:::steps
### Mettre les certificats sur le serveur

Copiez le certificat de votre autorité de certification dans le dossier `certs` du dossier de OneUptime, et rendez-le lisible par tous les utilisateurs du serveur :

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

Le fichier est au format PEM : il commence par `-----BEGIN CERTIFICATE-----`. Pour faire confiance à plusieurs autorités, mettez leurs certificats les uns après les autres dans le fichier. Un certificat au format DER se convertit avec `openssl x509 -inform der -in ca.crt -out ca.pem`. Git ne touche pas à vos fichiers du dossier `certs`.

### Nommer le fichier dans config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

Un chemin qui ne commence pas par `/` est lu depuis le dossier de OneUptime. Un `config.env` antérieur à ce paramètre n'a pas la ligne : `npm run update` l'ajoute.

### Démarrer OneUptime avec votre autorité de certification

```bash
npm start
```

`npm start` vérifie d'abord le fichier. Il s'arrête quand le fichier manque ou ne contient aucun certificat, et indique à combien d'autorités de certification OneUptime fait confiance.
:::

Docker Compose monte le fichier, en lecture seule, dans l'application, l'ingress, les sondes et le Runner global, et dans le worker, le worker critique et le telemetry writer de la surcharge montée en charge. Chacun lui fait confiance en plus des autorités de certification publiques : pour l'e-mail, l'authentification unique, les webhooks, les fournisseurs LLM, Let's Encrypt ou [votre propre serveur ACME](#commander-les-certificats-auprès-dun-autre-serveur-acme-ou-par-dns), et chaque moniteur. À leur démarrage, les sondes le donnent aussi aux navigateurs des moniteurs synthétiques. Le [démarrage rapide autonome](#démarrage-rapide-autonome-sans-clonage-sans-nodejs) le monte de la même façon dans son application, son ingress, sa sonde, son Runner global et son doctor : indiquez-le dans son `.env`, à partir du dossier où se trouve `compose.quickstart.yml`, par exemple `TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem`, puis lancez `docker compose -f compose.quickstart.yml up -d`. Il n'a pas de `npm start` qui vérifie le fichier : quand le fichier n'existe pas, le démarrage s'arrête avant de remplacer le moindre conteneur.

Chaque conteneur lit le fichier à son démarrage. Après avoir changé le contenu du fichier, redémarrez OneUptime :

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` et `NODE_TLS_REJECT_UNAUTHORIZED` dans `config.env` n'atteignent aucun conteneur : ils ne changent donc rien, et `npm run doctor` le signale quand il les trouve. Ne désactivez pas les vérifications de certificat pour joindre un tel serveur. N'importe qui sur le réseau pourrait alors lire et modifier ce qu'envoie OneUptime.

`TWILIO_CA_BUNDLE`, quand il est défini, nomme les seules autorités de certification auxquelles font confiance les requêtes de OneUptime vers Twilio : ni les publiques, ni les vôtres. Laissez-le vide, et ces requêtes font confiance aux deux.

**Santé OneUptime** dans l'Admin Dashboard avertit 30 jours avant l'expiration de l'une de vos autorités de certification, et signale quand l'une a expiré ou que le fichier ne peut pas être lu. Le paquet de support les liste dans `trustedCaCertificates` : le nom, l'émetteur, la date d'expiration et l'empreinte de chacune, jamais le fichier lui-même.

## Liste de contrôle pour la production

Docker Compose exécute une seule copie de chaque service sur un seul serveur, ce qui convient aux petites équipes et aux homelabs. Avant de vous y fier, passez cette liste en revue.

| Domaine | Que faire |
| --- | --- |
| **Secrets** | Aucune valeur de `config.env` n'est encore un secret factice `please-change-this-to-random-value`. Voir [Générer des secrets aléatoires](#générer-des-secrets-aléatoires), et [Changer le mot de passe de la base](#changer-le-mot-de-passe-de-la-base) pour une installation qui a démarré avec le secret factice dans `DATABASE_PASSWORD`. Vous seul pouvez lire `config.env` : `npm run doctor` indique quand d'autres utilisateurs du serveur le peuvent, et `npm run doctor -- --fix` y remédie. Voir [Garder les secrets dans votre gestionnaire de secrets](/docs/self-hosted/hardening#garder-les-secrets-dans-votre-gestionnaire-de-secrets). |
| **HTTPS** | On joint OneUptime en HTTPS et `HTTP_PROTOCOL=https` est défini. Voir [Configurer HTTPS](#configurer-https). |
| **Inscriptions** | Une fois que votre équipe a ses comptes, désactivez **Autoriser les inscriptions** sous **Paramètres > Authentification** dans l'Admin Dashboard. |
| **Liens de connexion** | La page de connexion propose d'envoyer par e-mail un lien qui connecte la personne, ce qui nécessite un serveur de messagerie. Si vous n'en voulez pas, désactivez **Autoriser la connexion avec un lien envoyé par e-mail** sous **Paramètres > Authentification** dans l'Admin Dashboard. Voir [Se connecter avec un lien envoyé par e-mail](/docs/introduction/your-account#se-connecter-avec-un-lien-envoyé-par-e-mail). |
| **Pare-feu** | Seuls les ports 80 et 443 (et SSH) sont ouverts sur Internet. OneUptime ne publie le port 5400 de PostgreSQL que sur `127.0.0.1`. Fermez tout autre port que vous publiez avec le pare-feu de votre fournisseur cloud : les règles `ufw` ne s'appliquent pas aux ports que Docker publie. |
| **Démarrage automatique** | Docker démarre à chaque démarrage du serveur, pour que OneUptime revienne après un redémarrage. Sur un serveur avec systemd, `systemctl is-enabled docker` affiche `enabled` ; sinon, exécutez `sudo systemctl enable docker`. Le programme d'installation l'active, et `npm start` et `npm run doctor` signalent quand il est désactivé. |
| **Adresses des visiteurs** | La page **Santé OneUptime** de l'Admin Dashboard ne signale pas que plusieurs personnes se connectent depuis une même adresse. Voir [Adresses des visiteurs](#adresses-des-visiteurs). |
| **Sauvegardes** | PostgreSQL est sauvegardé chaque jour et les copies quittent le serveur. Voir [Sauvegarder et restaurer](#sauvegarder-et-restaurer). Une restauration a été répétée : voir [Reprise après sinistre](/docs/installation/disaster-recovery#répéter-une-restauration). |
| **E-mail** | Un serveur de messagerie est configuré sous **Paramètres > Notifications > E-mails** dans l'Admin Dashboard, pour que OneUptime puisse envoyer invitations et notifications. Voir [SMTP](/docs/emails/smtp). |
| **Disque** | L'espace libre est surveillé. ClickHouse grandit avec la télémétrie que vous conservez (voir [Dimensionnement et planification de la capacité](/docs/installation/sizing)) ; le log de chaque conteneur est plafonné à 50 Mo (3 fichiers en rotation). La racine de données de Docker est sur un disque qui a de la place pour grandir : voir [Mettre les données de OneUptime sur leur propre disque](#mettre-les-données-de-oneuptime-sur-leur-propre-disque). |
| **Mises à jour** | OneUptime est mis à jour au moins une fois par semaine. Les versions sortent souvent. Voir [Mettre à jour OneUptime](#mettre-à-jour-oneuptime). |
| **Surveillance externe** | Quelqu'un hors de OneUptime est prévenu quand il s'arrête. Voir [Surveiller OneUptime de l'extérieur](#surveiller-oneuptime-de-lextérieur). |
| **Métriques propres** | OneUptime envoie ses propres métriques, traces et journaux à un système extérieur qui alerte sur eux. Voir [Surveiller OneUptime](/docs/self-hosted/monitor-oneuptime). |
| **Haute disponibilité** | Si vous en avez besoin, passez au [chart Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) sur Kubernetes. Voir [Déplacer OneUptime](/docs/installation/move). |

### Changer le mot de passe de la base

PostgreSQL garde le mot de passe avec lequel il a été créé : changer seulement `DATABASE_PASSWORD` dans `config.env` prive OneUptime de sa base. Pour donner un mot de passe propre à une installation qui a démarré avec le secret factice, changez-le dans PostgreSQL et dans `config.env` en même temps, puis redémarrez OneUptime :

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

Si vous avez défini `DATABASE_BACKUP_PASSWORD` et `DATABASE_RESTORE_PASSWORD`, donnez-leur aussi la nouvelle valeur.

## Sauvegarder et restaurer

PostgreSQL contient tout ce que vous configurez : moniteurs, incidents, pages de statut, utilisateurs. `npm run backup` l'exporte dans un fichier du dossier `Backups`, et `npm start` le planifie chaque nuit. L'Enterprise Edition peut aussi sauvegarder PostgreSQL et ClickHouse selon un planning, vers un stockage qui vous appartient, depuis l'Admin Dashboard : voir [Sauvegardes](/docs/installation/backups). [Reprise après sinistre](/docs/installation/disaster-recovery) indique ce que chaque façon de sauvegarder peut perdre, et comment répéter une restauration.

:::steps
### Donner au script de sauvegarde le mot de passe de la base

Laissez `DATABASE_BACKUP_PASSWORD` vide dans `config.env` pour réutiliser automatiquement `DATABASE_PASSWORD` (ou définissez un mot de passe dédié si PostgreSQL est externe).

### Lancer la sauvegarde

```bash
npm run backup
```

Il exécute Docker directement sans `sudo` et écrit `Backups/db-<date>T<time>Z-v<version>.backup`, nommé d'après son heure de début, en UTC, et la version de OneUptime qui l'a fait. Après une sauvegarde réussie, il supprime celles faites plus de `BACKUP_KEEP_DAYS` jours avant elle (14 par défaut ; 0 les garde toutes), et il refuse de démarrer quand le dossier a moins de place que la taille de la dernière sauvegarde plus un cinquième, plutôt que de remplir le disque où vit la base de données. Sauvegardez `config.env` (surtout `ENCRYPTION_SECRET`, ou le fichier que nomme `ENCRYPTION_SECRET_FILE`) séparément. Exécutez-le en tant que l'utilisateur à qui appartient `config.env`, ou en tant que root : personne d'autre ne peut lire un `config.env` privé.

Chaque exécution indique à OneUptime comment elle s'est passée : Configuration du serveur, dans l'Admin Dashboard, montre alors quand la dernière sauvegarde s'est terminée, et le signale quand une sauvegarde a échoué ou que la dernière date de plus d'une semaine. Une exécution dont le dump a échoué le dit et se termine par une erreur, pour qu'une tâche cron le voie.

Une sauvegarde qui échoue, ou aucune sauvegarde depuis une semaine, est un point à corriger dans Santé OneUptime, et les administrateurs principaux en sont informés par leurs [Notifications de panne](/docs/emails/email-providers#être-prévenu-quand-le-mail-ou-les-sondes-sarrêtent), puis une fois de plus quand les sauvegardes fonctionnent de nouveau.

### Vérifier la sauvegarde nocturne

`npm start` planifie `npm run backup` chaque jour à 03:00, heure de ce serveur : avec un timer systemd, `oneuptime-backup.timer`, quand il tourne en root, sinon dans `/etc/cron.d/oneuptime-backup`, sinon dans votre crontab. Chaque exécution planifiée écrit ce qu'elle a fait dans `Backups/backup.log`, et laisse 2 Go libres sur le disque en plus de son dump (un dixième d'un disque de moins de 20 Go) : quand il y a moins de place, elle ne fait aucun dump, et Configuration du serveur indique que la sauvegarde a échoué faute d'espace disque. Quand c'est un timer systemd, cette commande indique sa prochaine exécution :

```bash
systemctl list-timers oneuptime-backup.timer
```

Dans une crontab, `crontab -l` l'affiche. Pour sauvegarder à une autre heure, définissez `BACKUP_AT` dans `config.env` (par exemple `BACKUP_AT=01:30`) et exécutez `npm start`. Pour désactiver le planning, définissez `BACKUP_SCHEDULE=off` et exécutez `npm start`. `npm run doctor` signale quand le planning manque ou n'est plus à jour, et `npm run doctor -- --fix` le remet en place. `npm start` ne planifie rien tant que les sauvegardes planifiées de l'Enterprise Edition sont activées, ou tant qu'une tâche cron à vous exécute `npm run backup`. `backup.sh` et `restore.sh` s'exécutent depuis leur propre dossier : `bash /opt/oneuptime/backup.sh` fonctionne donc depuis n'importe quel dossier.

### Vérifier qu'une sauvegarde se restaure

Une sauvegarde écrite n'est pas encore une sauvegarde qui se restaure. Pour en vérifier une, exécutez :

```bash
npm run backup -- --verify
```

Après la sauvegarde, il restaure le dump dans un PostgreSQL temporaire sous Docker, avec `pg_restore --exit-on-error`, compte ses projets, et supprime le PostgreSQL temporaire. Rien de ce qu'utilise OneUptime ne change. Quand le dump ne se restaure pas, l'exécution dit pourquoi et se termine par une erreur, et le dump est conservé. Définissez `BACKUP_VERIFY=weekly` dans `config.env`, et la sauvegarde nocturne vérifie son dump une fois par semaine, et chaque nuit après une vérification qui n'a pas réussi.

La vérification a besoin d'espace disque libre là où Docker garde ses données, pour une seconde copie de la base. Quand il n'y en a pas assez, ou que Docker ne peut pas démarrer le PostgreSQL temporaire, la vérification ne s'exécute pas : l'exécution dit pourquoi et se termine par une erreur, et la sauvegarde est conservée. Chaque vérification indique à OneUptime comment elle s'est passée : Configuration du serveur montre donc quand une sauvegarde s'est restaurée pour la dernière fois et combien de temps a pris la restauration. Avec `BACKUP_VERIFY=weekly` et aucune vérification réussie en 30 jours, Configuration du serveur indique que les sauvegardes ne sont pas prouvées restaurables.

### Copier les sauvegardes hors du serveur

Une sauvegarde sur le même disque que la base de données ne survit pas à la perte de ce disque.

Définissez `BACKUP_OFFSITE_DESTINATION` dans `config.env`, et `npm run backup` y copie chaque sauvegarde qu'il fait, vérifie que la copie a la taille de la sauvegarde, et y supprime les copies faites plus de `BACKUP_KEEP_DAYS` jours avant elle, jamais celle qu'il vient de faire. Il copie avec rclone, dans l'image Docker `rclone/rclone` : il n'y a donc rien à installer. Laissé vide, comme il est livré, les sauvegardes restent sur ce seul serveur. `BACKUP_OFFSITE_DESTINATION` est l'un de ces choix :

- `s3://my-bucket/oneuptime` : un dossier dans un bucket Amazon S3. Indiquez la région du bucket dans `BACKUP_OFFSITE_REGION` (`us-east-1` si vide), et une clé d'accès dans `BACKUP_OFFSITE_ACCESS_KEY_ID` et `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, ou aucune sur un serveur dont le rôle d'instance peut utiliser le bucket.
- La même chose dans un stockage compatible S3, comme MinIO, Cloudflare R2, Backblaze B2 ou Wasabi, avec son adresse dans `BACKUP_OFFSITE_ENDPOINT`, par exemple `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime` : un dossier sur un serveur que vous joignez en SSH. Le chemin part de la racine de ce serveur : `sftp://backup@nas.example.com/~/oneuptime` est donc un dossier dans le dossier personnel de `backup`, et `nas.example.com:2222` se connecte au port 2222. Il se connecte avec la clé privée que nomme `BACKUP_OFFSITE_SSH_KEY`, sinon `~/.ssh/id_ed25519`, `id_ecdsa` ou `id_rsa`, et seulement à un serveur dont la clé est dans `~/.ssh/known_hosts` : connectez-vous-y une fois avec `ssh` pour l'y ajouter. Ce sont les fichiers de l'utilisateur qui exécute la sauvegarde ; la sauvegarde nocturne s'exécute en tant que l'utilisateur qui a lancé `npm start`.
- `/mnt/nas/oneuptime` : un dossier sur ce serveur, comme un partage réseau qui y est monté.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

La clé, ou le compte SSH, doit pouvoir y écrire, lire, lister et supprimer des fichiers. `npm run doctor` fait chacune de ces opérations avec un fichier de test, et dit laquelle a échoué : une erreur se voit donc avant la sauvegarde de la nuit. Les clés et la phrase secrète ne sont jamais affichées, ni écrites dans `Backups/backup.log`. L'export ClickHouse qu'écrit `--with-clickhouse`, décrit plus bas, est copié avec son dump : chacun de ses fichiers est vérifié pour avoir là-bas sa taille d'ici, et il est supprimé là-bas avec le dump. Une sauvegarde native de ClickHouse vers `File(...)` n'est pas copiée : elle reste dans le volume `oneuptime_clickhouse`, sur ce serveur. Pour l'avoir aussi hors du serveur, écrivez-la vers `S3(...)`, ou utilisez `--with-clickhouse`.

Quand une copie échoue, la sauvegarde reste dans le dossier `Backups`, l'exécution dit pourquoi et se termine par une erreur, et Configuration du serveur montre la sauvegarde en échec : elle indique que la dernière sauvegarde n'a pas été copiée hors du serveur. Sinon, Configuration du serveur indique si la dernière sauvegarde a été copiée hors du serveur, ou n'est que sur ce serveur. Un export ClickHouse qui n'est pas copié en entier est aussi une copie en échec, et ce qui en a été copié est supprimé là-bas. Quand la partie ClickHouse est une sauvegarde native vers `File(...)`, Configuration du serveur indique que la sauvegarde a été copiée hors du serveur, sauf sa partie ClickHouse.

Pour copier aussi `config.env`, avec l'`ENCRYPTION_SECRET` dont une restauration a besoin, définissez `BACKUP_OFFSITE_INCLUDE_CONFIG=true` et une longue phrase secrète dans `BACKUP_OFFSITE_PASSPHRASE`. À côté de chaque sauvegarde, `config.env` est copié chiffré avec cette phrase secrète, sous le nom `config-<date>T<time>Z-v<version>.env.enc`. Pour le lire, avec OpenSSL 1.1.1 ou plus récent, qui demande la phrase secrète :

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Gardez la phrase secrète ailleurs que sur ce serveur, par exemple dans un gestionnaire de mots de passe : sans elle, la copie de `config.env` est illisible.
:::

Seul le serveur lui-même joint PostgreSQL : il répond sur le port 5400 de `127.0.0.1`. Pour le sauvegarder depuis une autre machine, ouvrez un tunnel SSH depuis cette machine, puis connectez-vous à son propre port 5400 :

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details Publier PostgreSQL sur une adresse d'un réseau privé
Si un outil de votre réseau privé doit joindre PostgreSQL sans tunnel, publiez-le aussi sur l'adresse du serveur dans ce réseau, sur un port à part. Créez `docker-compose.override.yml` à côté de `docker-compose.yml` ; `npm start` et `npm run update` le lisent :

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

Mettez l'adresse privée du serveur lui-même à la place de `10.0.0.5`, jamais une adresse publique, et donnez d'abord à PostgreSQL un mot de passe propre (voir [Changer le mot de passe de la base](#changer-le-mot-de-passe-de-la-base)). Lancez ensuite `npm start`, et PostgreSQL répond aussi sur le port 5401 de cette adresse.
:::

ClickHouse conserve votre télémétrie dans le volume Docker `oneuptime_clickhouse`. Pour sauvegarder ClickHouse en même temps que PostgreSQL :

- **Petites instances** : passez `--with-clickhouse` (`npm run backup -- --with-clickhouse`, ou définissez `BACKUP_CLICKHOUSE=true` dans `config.env`) pour exporter chaque table ClickHouse vers `Backups/clickhouse-<date>T<time>Z-v<version>/`.
- **Grands volumes de télémétrie (`BACKUP DATABASE` natif)** : définissez `CLICKHOUSE_BACKUP_DESTINATION` dans `config.env` sur l'endroit où ClickHouse écrit la sauvegarde, puis lancez `npm run backup -- --clickhouse-native-backup` (ou définissez `CLICKHOUSE_NATIVE_BACKUP=true`). `File('clickhouse-{BACKUP}/')` la garde dans le volume `oneuptime_clickhouse`, sans rien à configurer ; `S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` la garde hors du serveur. ClickHouse l'écrit compressée, sans faire passer les lignes par le script.

`--with-clickhouse` enregistre une seule fois chaque table qui contient des lignes, et non les tables et vues construites dessus, que OneUptime recrée lui-même. Les lignes sont écrites sans compression, et une exécution est refusée quand le dossier n'a pas la place de les accueillir. Aucune des deux méthodes n'enregistre les coffres d'adresses et d'utilisateurs des Événements de sécurité, qui ne conservent que pendant 30 jours qui se cachait derrière une adresse ou un utilisateur.

Dans la destination d'une sauvegarde native, `{BACKUP}` devient le nom du dump, si bien que chaque sauvegarde a sa propre place : ClickHouse n'écrase aucune sauvegarde, donc une destination avec `{DAY}` échoue un mois plus tard, quand la sauvegarde de ce jour-là s'y trouve déjà. Une sauvegarde `File(...)` a besoin de place sur le disque de ClickHouse, et une exécution est refusée quand il en manque ; elle est supprimée avec son dump. Une sauvegarde dans S3 reste jusqu'à ce que les règles de cycle de vie du bucket la suppriment. Les clés n'apparaissent jamais sur une ligne de commande, ni dans ce qu'affiche la sauvegarde.

Quand la partie ClickHouse d'une exécution échoue, l'exécution se termine par une erreur, et Configuration du serveur montre la sauvegarde en échec : elle indique que PostgreSQL a été sauvegardé mais que la sauvegarde de ClickHouse a échoué.

Pour restaurer ClickHouse avec PostgreSQL, exécutez `npm run restore -- --with-clickhouse`. L'export est restauré dans une nouvelle base ClickHouse, qui ne prend qu'ensuite la place de celle de OneUptime ; celle-ci est conservée sous le nom `oneuptime_old_<time>`, sans ses vues matérialisées. Si une étape échoue, la base de ClickHouse reste telle qu'elle était. Une fois satisfait des données restaurées, supprimez l'ancienne avec la commande que la restauration affiche à la fin.

Pour restaurer plutôt une sauvegarde native, exécutez `npm run restore -- --clickhouse-native-restore` : elle est restaurée de la même façon. La sauvegarde note où elle est allée, sans ses clés, à côté du dump dans `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt` ; une sauvegarde dans S3 est donc restaurée avec les clés de `CLICKHOUSE_BACKUP_DESTINATION`. `--with-clickhouse` la restaure aussi quand la sauvegarde n'a pas d'export. Pour en restaurer une depuis un autre endroit, indiquez-le : `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

Pour restaurer PostgreSQL, laissez PostgreSQL tourner et définissez `DATABASE_RESTORE_*` dans `config.env` (laisser `DATABASE_RESTORE_PASSWORD` vide réutilise `DATABASE_PASSWORD`). Exécutez ensuite `npm run restore` (ou `bash restore.sh`) : il restaure la sauvegarde la plus récente du dossier `Backups`, et avant de demander confirmation, il indique quand cette sauvegarde a été faite, son âge, sa taille et la version qui l'a faite, et liste les cinq plus récentes. Pour en restaurer une autre, nommez-la : `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, ou définissez `DATABASE_RESTORE_FILENAME` sur son nom. Les sauvegardes qu'une version plus ancienne nommait `db-<day of the month>.backup` se restaurent de la même façon. Avant de demander confirmation, il vérifie aussi que `ENCRYPTION_SECRET` est la clé avec laquelle la sauvegarde a été chiffrée, et s'arrête si ce n'est pas le cas : réglez `ENCRYPTION_SECRET` sur la valeur qu'il avait sur l'installation qui a fait la sauvegarde, puis relancez-le. Une sauvegarde faite pendant le renouvellement de `ENCRYPTION_SECRET` a besoin des deux clés de ce renouvellement, telles que les avait l'installation qui l'a faite : la nouvelle comme `ENCRYPTION_SECRET`, et celle qu'elle a remplacée comme `ENCRYPTION_SECRET_PREVIOUS`.

La restauration arrête OneUptime elle-même, et le redémarre à la fin : laissez-le donc tourner. Avant de changer quoi que ce soit, elle enregistre la base de données telle qu'elle est dans `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` saute cette étape). Elle restaure la sauvegarde dans une nouvelle base de données, la met à niveau vers la version de OneUptime installée, et seulement ensuite la met à la place de la base de données de OneUptime, qu'elle conserve sous le nom `oneuptimedb_old_<time>`. Si une étape échoue, elle dit laquelle, et la base de données de OneUptime reste telle qu'elle était. Une fois satisfait des données restaurées, supprimez l'ancienne base avec la commande que la restauration affiche à la fin.

Une sauvegarde se restaure sur la version de OneUptime qui l'a faite, ou sur une plus récente. Pour revenir à une version plus ancienne sur une sauvegarde qu'elle a faite, exécutez `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback` : il extrait cette version et met la sauvegarde à la place de la base de données avant de la démarrer, comme le décrit [Revenir en arrière sur Docker Compose](/docs/installation/upgrading#revenir-en-arrière-sur-docker-compose). `npm run rollback` remonte jusqu'à la 14.0.94 : pour une version plus ancienne, extrayez son tag et réglez `APP_TAG` sur celle-ci, comme le dit cette section, puis restaurez une sauvegarde faite par cette version. Avec votre propre PostgreSQL (`DATABASE_RESTORE_HOST`), son utilisateur doit avoir le droit de créer des bases de données (`ALTER USER <user> CREATEDB;`), et doit posséder la base de données de OneUptime ou être superutilisateur.

> [!CAUTION]
> `restore.sh` remplace toute la base de données par la sauvegarde : tout ce qui a changé depuis la sauvegarde disparaît de OneUptime. Il demande confirmation avant de commencer ; vérifiez la sauvegarde et le nom de la base de données qu'il affiche.

## N'exécuter que ce dont vous avez besoin

Beaucoup de serveurs font tourner OneUptime pour une seule tâche, comme surveiller des sites web et publier une page de statut. Un administrateur principal peut désactiver les produits que personne n'utilise, pour tous les projets du serveur à la fois, sous **Paramètres > Produits** dans l'Admin Dashboard.

- Les **préréglages** règlent tous les interrupteurs en un clic : **Surveillance et pages de statut** garde Moniteurs, Incidents, Astreinte, Pages de statut et Maintenance planifiée ; **Réponse aux incidents** ajoute Alertes, SLOs, Flux de travail et Runbooks ; **Tout** garde tous les produits. **Choisir les produits un par un** bascule un seul produit. Utilisateurs, Équipes et Paramètres du projet sont toujours activés.
- Un produit désactivé disparaît du menu **Produits** de chaque projet, de l'accueil et de la recherche, et **Paramètres du projet > Produits** l'affiche comme désactivé. Un lien vers l'une de ses pages indique que le produit est désactivé sur ce serveur et qui peut l'activer.
- L'API, les flux de travail et les applications Slack, Microsoft Teams, Mattermost et Matrix refusent de créer, modifier ou supprimer les enregistrements du produit, et Demander à l'IA le laisse de côté. La lecture fonctionne toujours, car les produits qui restent activés affichent des enregistrements d'autres produits : un incident nomme ses moniteurs.
- OneUptime AI ne lance aucun travail sur le produit : ni investigation, ni brouillon de post-mortem, ni correction, ni correctif de code, ni analyse. Tant que Runbooks est désactivé, un runbook s'exécute toujours selon sa propre planification, son webhook et ses règles, et rien d'autre n'en lance un : ni une personne, ni la remédiation automatique, ni OneUptime AI, ni un playbook de sécurité, ni un flux de travail.
- Rien n'est supprimé, et ce qui tourne déjà continue de tourner : les moniteurs continuent leurs vérifications, les pages de statut publiées restent en ligne, et la télémétrie continue d'arriver, sauf si vous arrêtez aussi l'ingestion. Un produit réactivé revient tel qu'il était.

Pour définir les produits sous forme de code, réglez `SERVER_PRODUCTS` dans `config.env` (Helm : `products.onThisServer`) sur `everything`, `monitoring-and-status-pages`, `incident-response`, ou sur les produits à garder activés, par leur clé, comme `monitors,incidents,on-call,status-pages`. C'est une valeur de départ : dès qu'un administrateur enregistre **Paramètres > Produits**, ce qu'il a enregistré s'applique.

### Le profil Surveillance et pages de statut

Pour un serveur qui ne fait que surveiller des sites web et des API et publier des pages de statut, définissez ces valeurs dans `config.env`, puis lancez `npm start` :

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| Paramètre | Ce qu'il fait |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | Chaque projet propose Moniteurs, Incidents, Astreinte, Pages de statut et Maintenance planifiée. |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime ne conserve aucun des logs, métriques, traces ou profils qu'on lui envoie. Les traps SNMP que les sondes transmettent ne sont pas non plus conservés comme logs, mais déclenchent toujours des incidents et des alertes par les moniteurs qui les surveillent. Journaux, Métriques, Traces, Profils de performance et Exceptions apparaissent comme désactivés. |
| `GLOBAL_RUNNER_REPLICAS=0` | Le service `global-runner` ne démarre pas. Seuls les runbooks et les corrections de code de OneUptime AI l'utilisent. |
| `MQTT_INGEST_ENABLED=false` | Les écouteurs MQTT auxquels les appareils IoT envoient leurs données sont désactivés. |

Six services tournent toujours : `ingress`, `app`, `probe-1`, `browser-runner`, `postgres` et `clickhouse`. ClickHouse reste, car les moniteurs y conservent leurs résultats et leurs logs. Sur Kubernetes, définissez `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` et `globalRunner.enabled: false` dans vos valeurs Helm.

**Ce qu'il lui faut.** Mesuré sur la version 18.3.0 avec Docker Compose, chaque service limité aux mêmes 4 cœurs de processeur, comme sur un serveur à 4 cœurs. La mémoire est celle que rapporte `docker stats`, la moyenne de cinq relevés à 30 secondes d'intervalle :

| Service | Au repos | Avec 100 moniteurs |
| --- | --- | --- |
| `ingress` | 397 Mio | 389 Mio |
| `app` | 623 Mio | 659 Mio |
| `probe-1` | 196 Mio | 173 Mio |
| `postgres` | 186 Mio | 198 Mio |
| `clickhouse` | 550 Mio | 574 Mio |
| `valkey` | 12 Mio | 13 Mio |
| Total | 1 964 Mio | 2 006 Mio |

Au repos : 10 minutes après que OneUptime est prêt, sans moniteur. Avec 100 moniteurs : 30 minutes après l'ajout de 100 moniteurs Website qui vérifient chaque minute et d'une page de statut publique qui les affiche. Au démarrage de OneUptime, les services utilisent davantage pendant une minute ou deux : jusqu'à 3 639 Mio à eux tous. Au repos, aucun n'a utilisé plus d'un dixième d'un cœur de processeur.

Au bout de ces 30 minutes, les données de PostgreSQL occupaient 189 Mio et celles de ClickHouse 322 Mio, presque entièrement ses propres journaux : les vérifications des moniteurs occupaient moins de 2 Mio.

Ce profil tourne donc sur un serveur avec 4 cœurs de processeur et 6 Go de mémoire, avec de la marge pour le système, Docker et une mise à jour. nginx dans `ingress` démarre un worker par cœur : sur un serveur avec plus de cœurs, il utilise donc davantage, environ 655 Mio sur 32 cœurs.

Avec ses réglages par défaut, une sonde vérifie jusqu'à 50 moniteurs à la fois : 5 workers (`GLOBAL_PROBE_1_MONITORING_WORKERS`) de 10 moniteurs chacun (`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`). Elle en demande d'autres dès qu'elle a de la place, et n'est ainsi pas limitée à 50 moniteurs par minute : mesurée avec 252 moniteurs de site web, d'API et de port qui vérifient chaque minute, elle a vérifié chacun d'eux chaque minute. La mesure ci-dessus a gardé ces réglages par défaut : la sonde a vérifié chacun des 100 moniteurs chaque minute. Une sonde qui prend du retard le signale dans Santé OneUptime, dans le tableau de bord admin : augmentez l'un ou l'autre réglage dans `config.env` pour qu'elle en vérifie plus à la fois.

## Limites de mémoire

Sur un serveur où Docker dispose de moins de 16 Go de mémoire, `npm start` donne à ClickHouse, Valkey et `probe-1` leur propre limite de mémoire et l'écrit dans `config.env`. Les services de OneUptime n'exécutent plus Node.js et n'ont aucune limite à définir : `npm start` réserve à la place une part de la mémoire pour chacun, autant qu'en avait son tas Node.js. Un moment de forte charge fait alors travailler un service dans sa propre limite, au lieu de priver de mémoire tout le serveur. Avec les tampons partagés de PostgreSQL et les parts réservées, les limites atteignent ensemble environ les quatre cinquièmes de la mémoire, et `npm start` affiche ce qu'il a défini.

| Paramètre | Ce qu'il limite | Part de la mémoire | Au moins |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, en octets | 1/3 | 1024 Mo |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 Mo |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` et `browser-runner`, chacun séparément : la sonde et les navigateurs de ses exécutions synthétiques | — | 2048 Mo |

`GLOBAL_PROBE_1_MEMORY_LIMIT` vaut 2048 Mo sur chaque serveur où il est défini : de la place dans `browser-runner` pour une exécution synthétique jusqu'à 1,5 Gio, si bien que `probe-1` fait ses exécutions synthétiques une à une, ce que le journal de `browser-runner` indique au démarrage. Cette limite ne compte pas dans les quatre cinquièmes, car le navigateur d'une exécution, en général 600 à 900 Mio, n'occupe sa mémoire que pendant l'exécution. Tant que `config.env` définit `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` ou `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`, `npm start` ne donne aucune limite à `probe-1`, et l'indique à chaque démarrage : un `config.env` de la version 18.3.0 ou antérieure les définit à `4` et `1610612736`, soit quatre exécutions à la fois de jusqu'à 1,5 Gio chacune, que 2048 Mo ne peuvent pas contenir. Videz les deux pour que la limite soit définie.

`npm start` remplit un paramètre vide ou absent, et garde une valeur que vous avez définie : un paramètre que vous videz est dimensionné à nouveau au démarrage suivant. Avec 16 Go ou plus, il n'en définit aucun, et chaque service garde sa propre valeur par défaut. Il n'en définit aucun non plus avec la surcharge faible RAM, qui limite elle-même chaque conteneur. Une installation antérieure à ces paramètres a `VALKEY_MAX_MEMORY=2gb` dans `config.env`, que `npm start` garde : quand il indique que les limites prennent une trop grande part de la mémoire, videz ce paramètre.

`npm start` écrit aussi dans `config.env` la mémoire pour laquelle il a dimensionné les limites, sous `ONEUPTIME_MEMORY_SIZED_FOR`. Quand la mémoire de Docker varie de plus de 5 %, comme quand vous redimensionnez le serveur, il redimensionne chaque limite qui a encore la valeur qu'il a écrite. Avec 16 Go ou plus, et sans la surcharge montée en charge, il les vide, pour que chaque service reprenne sa propre valeur par défaut. Il affiche chaque limite qu'il a changée. Une limite que vous avez changée reste telle que vous l'avez définie ; quand elle est inférieure à la moitié de ce que `npm start` lui donnerait, `npm start` le signale à chaque démarrage.

ClickHouse refuse une requête qui lui ferait dépasser sa limite, et un Valkey plein refuse les écritures, que les émetteurs de télémétrie réessaient. Un `config.env` d'avant 19.0.0 peut encore contenir les tas Node.js que `npm start` y a écrits, comme `APP_NODE_MAX_HEAP_MB` : `npm start` vide chacun de ceux qui ont encore la valeur qu'il a écrite, car plus rien ne les lit, et le serveur nomme celui que vous avez défini vous-même.

Avec la surcharge montée en charge, `npm start` dimensionne les limites sur chaque serveur, de 16 Go ou plus aussi, et réserve une part pour chaque réplica des services `worker`, `critical-worker` et `telemetry-writer` de la surcharge. Son Valkey prend `SCALE_VALKEY_MAX_MEMORY`, 4 Go si vide, au lieu de `VALKEY_MAX_MEMORY`, et PostgreSQL 1 Go de shared buffers. La surcharge ne démarre ce Valkey que si `COMPOSE_PROFILES` nomme un profil, n'importe lequel : avec la surcharge seule, `npm start` n'en compte aucun et laisse les 4 Go à ClickHouse. Les parts des services sont donc plus petites, et ClickHouse prend ce qui reste de 85 % de la mémoire. Aucun service ne se voit réserver plus de 8096 Mo.

| Paramètre | Ce qu'il limite | Part de la mémoire | Au moins |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, en octets | Le reste de 85 % | 1024 Mo |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` et `browser-runner`, chacun séparément : la sonde et les navigateurs de ses exécutions synthétiques | 1/8 | 2048 Mo |

Sur un serveur de 16 Go avec chaque niveau à ses deux réplicas, les limites atteignent 85 % de la mémoire. `probe-1` exécute une vérification synthétique à la fois sur un serveur de 16 Go, deux à la fois sur 32 Go, et quatre sur 64 Go. Quand `WORKER_REPLICAS`, `CRITICAL_WORKER_REPLICAS` ou `TELEMETRY_WRITER_REPLICAS` fait tourner plus de réplicas et porte les limites au-delà des neuf dixièmes de la mémoire, `npm start` nomme le paramètre à baisser. Retirez la surcharge sur un serveur de 16 Go ou plus, et `npm start` vide les limites qu'il a écrites.

## Profils faible RAM et montée en charge

Deux fichiers Compose complémentaires accompagnent `docker-compose.yml` pour dimensionner OneUptime sur des hôtes contraints ou des serveurs multicœurs sans modifier le fichier de base.

### Surcharge faible RAM (serveurs 4–8 Go)

Superposez `docker-compose.low-ram.yml` pour plafonner la mémoire des conteneurs, ajuster PostgreSQL (`shared_buffers=128MB`, `effective_cache_size=384MB`, `max_connections=100`), plafonner Valkey (`VALKEY_MAX_MEMORY=256mb`) et les caches de marques ClickHouse (`64 MiB` / `32 MiB`), désactiver l'ingestion de télémétrie et omettre `global-runner` :

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

La surcharge limite `ingress` à 512 Mio et son nginx à deux workers au lieu d'un par cœur : il ne lui faut donc pas plus de mémoire sur un serveur avec plus de cœurs. Pour un autre nombre, définissez `NGINX_WORKER_PROCESSES` dans `config.env` et relancez la commande ci-dessus : chaque worker prend environ 7 Mio, et avec quatre, `ingress` a utilisé 359 Mio sur la version 18.3.0.

`npm start`, `npm run update` et les autres scripts npm ajoutent la surcharge tant que `config.env` la nomme, suivie d'un `docker-compose.override.yml` quand vous en gardez un. `SERVER_PRODUCTS=monitoring-and-status-pages` donne à chaque projet les produits pour lesquels la surcharge est dimensionnée : la surveillance, les pages de statut, les incidents et l'astreinte. L'ingestion de télémétrie reste désactivée avec la surcharge, quoi que dise `SERVER_PRODUCTS`.

Là où Docker a moins de 8 Go, le programme d'installation demande s'il faut utiliser ce profil, tout comme `npm start` dans un terminal : la réponse va dans `config.env`, et `ONEUPTIME_COMPOSE_OVERLAY=none` garde un non, pour qu'aucun des deux ne redemande. Pour faire tourner la pile complète, définissez `ONEUPTIME_COMPOSE_OVERLAY=none`, et `SERVER_PRODUCTS` sur les produits que vous voulez, puis exécutez `npm start`. Un `config.env` qui nomme la surcharge dans `COMPOSE_FILE`, comme ce guide le disait auparavant, continue de fonctionner.

### Surcharge montée en charge et profils optionnels (serveurs 16+ Go)

Superposez `docker-compose.scale.yml` pour relever les limites mémoire de PostgreSQL, ClickHouse et Valkey et isoler en option des niveaux dédiés `worker`, `critical-worker`, `telemetry-writer` et `pgbouncer` avec les profils Docker Compose :

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Placez-les dans `config.env`, en ne gardant que les profils que vous utilisez et leurs paramètres du tableau ci-dessous, puis exécutez `npm start`. `npm start` et `npm run update` exécutent Compose avec `config.env` : les deux gardent donc la surcharge et ses profils. `COMPOSE_PROFILES` liste chaque profil que vous utilisez : avec le ClamAV fourni, `COMPOSE_PROFILES=clamav,worker`. Ils gardent aussi un `docker-compose.override.yml` : Compose ne le lit de lui-même que tant que `COMPOSE_FILE` n'est pas défini, ils l'ajoutent donc après les fichiers que nomme `COMPOSE_FILE`.

| Profil | Ce qu'il ajoute | Paramètres correspondants dans `config.env` |
| --- | --- | --- |
| `worker` | Workers qui exécutent les tâches en arrière-plan à la place de `app` (`WORKER_REPLICAS`, `2` par défaut). | Définissez `DISABLE_QUEUE_WORKERS=true` pour que `app` ne serve que l'API, l'interface et l'ingestion. |
| `critical-worker` | Workers qui prennent seuls les alertes et escalades d'astreinte, les résultats des sondes, les évaluations des moniteurs de télémétrie et les suites des nouveaux incidents, pour qu'un afflux de télémétrie ne puisse pas les ralentir (`CRITICAL_WORKER_REPLICAS`, `2` par défaut). | Définissez `WORKER_QUEUES=-critical` pour que `app` et `worker` leur laissent ces files d'attente. |
| `telemetry-writer` | Niveau d'écriture fan-in ClickHouse de taille fixe (`TELEMETRY_WRITER_REPLICAS`, `2` par défaut). | Définissez `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | Regroupeur de connexions transactionnelles PgBouncer sur le port interne `6432`. | Définissez `DATABASE_HOST=pgbouncer` et `DATABASE_PORT=6432`. |

`npm start` s'arrête avant de démarrer quoi que ce soit tant que `config.env` confie du travail à un niveau qui ne tournerait pas, et dit quoi ajouter : `DISABLE_QUEUE_WORKERS=true` sans service `worker` ne laisserait les files d'attente à personne, si bien qu'aucune notification ne serait envoyée et aucune tâche planifiée exécutée, et `WORKER_QUEUES=-critical` sans service `critical-worker` ne laisserait les alertes d'astreinte à personne. Quand un niveau tourne sur un autre serveur, comme des workers qui prennent leurs tâches dans le PostgreSQL de ce serveur, nommez-le dans `config.env`, comme dans `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

Les conteneurs `worker` ne démarrent que les workers des files d'attente (`APP_ROLE=worker`), et les conteneurs `telemetry-writer` que les points de terminaison de télémétrie (`APP_ROLE=telemetry-writer`) : aucun ne sert l'API, l'interface ou la documentation, ni n'écoute l'OTLP sur gRPC ou MQTT. Pour que l'un d'eux démarre aussi l'API, l'interface et la documentation, définissez `WORKER_APP_ROLE=all` ou `TELEMETRY_WRITER_APP_ROLE=all` dans `config.env`. Les conteneurs `critical-worker` ne démarrent que les workers des files critiques (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), quoi que `WORKER_QUEUES` dans `config.env` donne aux autres.

Avec la surcharge, `npm start` dimensionne les limites de mémoire selon le serveur et réserve une part de la mémoire pour chaque `worker`, `critical-worker` et `telemetry-writer`, comme le dit la section sur les limites de mémoire ci-dessus.

Vous pouvez aussi affiner les limites des bases de données directement dans `config.env` via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE`, et la mémoire de Valkey : avec cette surcharge, c'est `SCALE_VALKEY_MAX_MEMORY` (`4gb` si vide), et non `VALKEY_MAX_MEMORY`.

Avec le profil `pgbouncer`, PostgreSQL ne voit que les connexions qu'ouvre le pool de PgBouncer : au plus `PGBOUNCER_DEFAULT_POOL_SIZE` (200 par défaut), plafonné par `PGBOUNCER_MAX_DB_CONNECTIONS`. Une fois qu'elles sont toutes utilisées, les instructions attendent dans PgBouncer et, après `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 secondes), sont refusées. **Santé > Capacité** lit le pool de PgBouncer : dès qu'une instruction y a attendu une seconde, ou que des instructions attendent lors de deux lectures à une seconde d'intervalle, **Connexions PostgreSQL** est proche de sa limite et les administrateurs principaux reçoivent un e-mail. Un pool plein sans rien en attente est sain. Augmentez `PGBOUNCER_DEFAULT_POOL_SIZE` dans `config.env`, dans la limite de `PGBOUNCER_MAX_DB_CONNECTIONS` (450 par défaut) et de `POSTGRES_MAX_CONNECTIONS` (500 par défaut), en augmentant aussi ceux-ci quand il le faut, et exécutez `npm start`. Ou donnez plus de CPU à PostgreSQL, pour que chaque instruction garde sa connexion moins longtemps. En plus des connexions du pool, PostgreSQL en a une par serveur qui exécute des tâches en arrière-plan : c'est par elle qu'il apprend les nouvelles tâches.

Pour garder la surcharge et ses profils à travers `npm start` et `npm run update`, définissez-les dans `config.env` : `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, et `COMPOSE_PROFILES` avec les profils que vous faites tourner, comme `worker,pgbouncer`. `config.example.env` liste chaque paramètre que lit la surcharge.

Pour savoir si un serveur a besoin de la surcharge, ouvrez **Admin Dashboard → Santé OneUptime → Capacité**. Le **Plan de capacité** dit si quelque chose manque de marge sur le serveur : une limite presque atteinte, ou de la télémétrie refusée. Dès que c'est le cas, il affiche les lignes de `config.env` qui font tourner les paliers du profil `medium`, fusionnées avec les fichiers et profils que `config.env` nomme déjà, puis `npm start`.

## Mettre les données de OneUptime sur leur propre disque

PostgreSQL, ClickHouse, Valkey et ClamAV gardent leurs données dans des volumes Docker, sous la racine de données de Docker : `/var/lib/docker`, sauf si vous l'avez déplacée. Sur la plupart des serveurs cloud, elle se trouve sur le petit disque système, même quand un disque plus grand est attaché pour les données : OneUptime remplit alors le disque système et laisse le plus grand vide. `npm start` avertit quand la racine de données de Docker est sur un disque de moins de 100 Go alors qu'un disque plus grand est monté, et `npm start` et `npm run doctor` avertissent quand moins d'un cinquième de son disque est libre. Pour voir où Docker garde ses données, et combien de place a ce disque :

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

Ces étapes déplacent la racine de données de Docker, et les données de OneUptime avec elle, vers un disque monté sur `/data` : mettez à la place le point de montage de votre disque. OneUptime est arrêté de la première étape jusqu'à son redémarrage, et la copie prend d'autant plus de temps qu'il y a de données. Si Docker utilise le magasin d'images containerd, les images restent dans `/var/lib/containerd`, sur le disque système : les données de OneUptime sont déplacées quand même. Sur un nouveau serveur, il n'y a rien à copier : avant le premier `npm start`, définissez `data-root` comme le dit la troisième étape, puis exécutez `sudo systemctl restart docker`.

:::steps
### Arrêter OneUptime et Docker

Dans le dossier `oneuptime` :

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Copier les données de Docker sur le disque

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` conserve le propriétaire et les permissions de chaque fichier : installez-le d'abord si le serveur ne l'a pas. L'ancienne racine de données reste, renommée, jusqu'à ce que OneUptime tourne depuis la nouvelle.

### Y faire pointer Docker

Définissez `data-root` dans `/etc/docker/daemon.json`. Si le fichier n'existe pas, créez-le avec ceci :

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

S'il existe, ajoutez la ligne `data-root` entre ses accolades, avec une virgule entre elle et la ligne qui la précède.

### Démarrer Docker et OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

La deuxième commande affiche `/data/docker`. Si Docker ou OneUptime ne démarre pas, remettez les choses comme elles étaient : exécutez `sudo systemctl stop docker docker.socket`, retirez la ligne `data-root` de `/etc/docker/daemon.json`, exécutez `sudo mv /var/lib/docker.old /var/lib/docker` et `sudo systemctl start docker`, puis `npm start`.

### Supprimer l'ancienne copie

Une fois que OneUptime affiche vos moniteurs, incidents et télémétrie comme avant :

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Agrandir le disque

Quand le disque sur lequel Docker garde ses données se remplit, un serveur cloud peut l'agrandir sur place pendant que OneUptime tourne. Agrandissez le disque dans la console de votre fournisseur, puis agrandissez sa partition et son système de fichiers sur le serveur. Pour voir lesquels c'est :

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

Pour un système de fichiers ext4 sur la partition 1 de `/dev/nvme0n1` :

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

Pour XFS, agrandissez plutôt le système de fichiers avec `sudo xfs_growfs` et son point de montage, comme `sudo xfs_growfs /`. Un disque sans partitions n'a besoin que de l'agrandissement de son système de fichiers. Avec LVM, agrandissez la partition, puis le volume physique et le volume logique avec son système de fichiers, comme `sudo pvresize /dev/sda2` et `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` est fourni par le paquet `cloud-guest-utils` (`cloud-utils-growpart` sur les systèmes basés sur RHEL).

## Effectuer les opérations courantes

`./oneuptime`, dans le dossier où OneUptime est installé, effectue les opérations courantes d'une installation Docker Compose. Chacune n'agit que sur le projet Compose de cette installation : aucune commande n'arrête ni ne supprime les conteneurs, les images ou les volumes de quoi que ce soit d'autre sur le serveur.

```bash
./oneuptime start              # start OneUptime with config.env
./oneuptime stop               # stop it, and keep its data
./oneuptime restart worker     # restart one service
./oneuptime status             # its containers, then what needs attention
./oneuptime logs app           # the last 100 lines of the app's log
./oneuptime logs app -f        # and follow it
./oneuptime doctor             # check the installation
./oneuptime update             # update to the latest release
./oneuptime backup             # back up its data
./oneuptime help               # every command
```

`logs`, `ps`, `stop` et `restart` n'ont besoin que de Docker : ils fonctionnent donc sur un serveur sans Node.js ni npm. Les autres commandes exécutent les mêmes scripts que `npm start`, `npm run update` et les autres, avec Node.js et sans npm, sauf `upgrade`, qui a besoin de npm comme `npm run upgrade`. Les scripts npm fonctionnent toujours. Donnez le service à `npm run logs` après `--`, comme dans `npm run logs -- app` : npm avertit que `--services=app` cessera de fonctionner. Quand `./oneuptime doctor` exécute le doctor, ses corrections nomment des commandes `./oneuptime`.

### Changer l'adresse, HTTPS ou les produits

L'installateur demande l'adresse à laquelle on ouvre OneUptime, la façon de s'y connecter en HTTPS et les produits qu'il fait tourner, mais seulement sur un nouveau serveur. `./oneuptime configure` pose les mêmes questions sur une installation que vous avez déjà. Chaque question montre la valeur actuelle dans `config.env`, que vous gardez en appuyant sur Entrée. Il ne change que les paramètres que vous avez changés, puis démarre OneUptime avec eux. Docker Compose ne recrée que les conteneurs dont les paramètres ont changé.

```bash
./oneuptime configure
```

Pour donner les réponses sans qu'on vous les demande, comme dans un script :

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` prend `http`, `letsencrypt` ou `proxy` (votre propre reverse proxy). `--products` prend `everything`, `monitoring-and-status-pages` ou `incident-response`. Ajoutez `--no-restart` pour modifier `config.env` sans démarrer OneUptime.

Pour lire ou modifier un paramètre, puis démarrer OneUptime avec lui :

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` indique quels services lisent le paramètre, et `./oneuptime start` les recrée avec lui. Il refuse un nom qu'aucune partie de OneUptime ne lit, et nomme le paramètre que vous vouliez probablement dire.

### Démarrer OneUptime au démarrage du serveur

```bash
./oneuptime enable-boot
```

Ainsi, systemd démarre Docker au démarrage du serveur. Docker redémarre ensuite les conteneurs de OneUptime.

## Mettre à jour OneUptime

Sauvegardez d'abord, puis lancez :

```bash
git checkout release
npm run update
```

`npm run update` ajoute à votre `config.env` les nouveaux paramètres de `config.example.env` (vos propres valeurs sont conservées), récupère les nouvelles images et démarre la nouvelle version. Comme `npm start`, il se termine par **OneUptime is up!**

Les nouveaux paramètres vont à la fin de `config.env`, sous une ligne qui nomme la version, chacun avec le commentaire de `config.example.env` qui l'explique, et `npm run update` affiche leurs noms. Un paramètre qu'aucune version ne lit plus reste où il est : `npm run update` le nomme, pour que vous puissiez supprimer sa ligne.

La version qui tourne continue de servir pendant que la nouvelle démarre. Les migrations de base de données de la nouvelle version s'exécutent d'abord, dans un conteneur à part. La plupart prennent quelques secondes. Une migration qui construit un index sur une grande table, ou qui attend un verrou, peut prendre de nombreuses minutes. Laissez-la se terminer : l'arrêter annule la migration, et le `npm start` suivant la relance. Puis la nouvelle application démarre à côté de l'ancienne, et prend le relais dès qu'elle est prête. Entre-temps, OneUptime ne répond pas pendant environ deux secondes, le temps que Docker remplace `ingress`. Si la nouvelle application n'est jamais prête, l'ancienne continue de servir, et `npm run update` s'arrête et dit pourquoi, avec les dernières lignes de son journal.

Docker laisse une minute à l'ancienne application pour s'arrêter. L'application s'en sert pour terminer les tâches d'arrière-plan qu'elle exécute et pour enregistrer les données qu'elle garde en mémoire. Une tâche qui tourne encore vers la fin de cette minute est arrêtée, et la file d'attente la relance au bout de quelques minutes.

La seconde application a besoin de 512 Mo de mémoire libre pendant une minute environ. S'il y en a moins, `npm start` le dit, l'ancienne application s'arrête d'abord, et OneUptime ne répond pas tant que la nouvelle n'est pas prête. Les migrations s'exécutent alors au démarrage de la nouvelle application, et Docker lui laisse 20 minutes. Si elles prennent plus longtemps, `npm run update` s'arrête avec `dependency failed to start`, et `npm run doctor` nomme la migration qui tourne encore. Quand elle est terminée, exécutez `npm start` pour démarrer le reste.

Avant de télécharger, `npm run update` vérifie que le disque où Docker garde ses images a de la place pour les nouvelles : à peu près autant que les images de OneUptime qui tournent maintenant, plus 2 Go pour les bases de données. S'il y en a moins, il s'arrête avant de rien changer et indique combien libérer ; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` met à jour quand même. Une fois la nouvelle version démarrée, il supprime les images des versions précédentes qu'aucun conteneur n'utilise, pour qu'elles ne remplissent pas le disque de mise à jour en mise à jour. Il ne supprime que les images de OneUptime restées sans tag et celles que cette installation a exécutées, jamais une image qu'un conteneur utilise, et jamais un volume. Une image avec un tag reste tant qu'une autre installation du serveur peut encore en avoir besoin, comme une copie de staging arrêtée : elle est nommée, avec le `docker image rm` qui la supprime une fois que plus rien n'en a besoin. Pour les garder, lancez `npm run update -- --keep-old-images` ou définissez `ONEUPTIME_KEEP_OLD_IMAGES=true` dans `config.env`. `npm run cleanup` les supprime chaque fois que vous le lancez.

`npm run update` vérifie aussi ce dont le téléchargement a besoin avant de rien changer, comme le fait `npm start` : il avertit quand ce serveur passe par un proxy et que le démon Docker n'en a aucun, et s'arrête sur un `IMAGE_REGISTRY` que Docker Compose refuse. `ONEUPTIME_SKIP_PREFLIGHT=true npm run update` saute ces vérifications. Quand le téléchargement échoue, Docker dit pourquoi, et `npm run update` dit où vous en êtes : la version qui tournait tourne toujours, et les fichiers de ce dossier et `config.env` sont ceux de la nouvelle version. Une fois que Docker peut télécharger, relancez `npm run update`.

Avant de changer quoi que ce soit, `npm run update` demande s'il faut exécuter `npm run backup`. Avec les sauvegardes de l'Enterprise Edition configurées et les sauvegardes planifiées activées, il fait plutôt sauvegarder PostgreSQL par l'application qui tourne, quand la nouvelle version a des migrations de base de données à exécuter, et attend cette sauvegarde : quand elle échoue, la mise à jour s'arrête avec son erreur et ne change rien. Avec `npm run backup` planifié chaque nuit et personne au terminal pour répondre, comme dans une tâche cron, il exécute d'abord `npm run backup`, sauf si la nouvelle version n'a aucune migration à exécuter. `ONEUPTIME_SKIP_BACKUP=true npm run update` ne fait aucune sauvegarde, et `SKIP_PRE_UPGRADE_BACKUP=true npm run update` aucune de celles de l'Enterprise Edition.

`npm run upgrade` fait tout cela, et plus encore : il s'arrête avant de changer quoi que ce soit quand `npm run doctor` trouve un point à corriger, et indique ensuite ce qui est apparu et ce qui a disparu. Voir [Mettre à niveau en une seule commande](/docs/installation/upgrading#mettre-à-niveau-en-une-seule-commande).

Passer à une nouvelle version majeure (de 13 à 14, par exemple) peut demander davantage : lisez [Mettre à niveau OneUptime](/docs/installation/upgrading) avant de commencer.

`APP_TAG=release` dans `config.env` récupère toujours la dernière version de la Community Edition. Pour rester sur une version, réglez `APP_TAG` sur son numéro, par exemple `14.0.22`. Pour l'Enterprise Edition, les tags sont `enterprise-release` et `enterprise-14.0.22`.

Pour suivre plutôt le canal stable, réglez `APP_TAG=stable` (`enterprise-stable` pour l'Enterprise Edition) et exécutez `npm run update` : ce dossier suit alors la branche `stable`, qui contient la version la plus récente sortie depuis une semaine sans version corrective. [Canaux de version](/docs/installation/upgrading#canaux-de-version) en dit plus.

Pour passer à une version et y rester, exécutez `ONEUPTIME_UPDATE_TO=18.3.0 npm run update` : il récupère les fichiers de cette version et y règle `APP_TAG`, pour que les images de la version tournent avec ses propres fichiers. `npm run update` s'arrête avant de rien changer quand la mise à jour sauterait une version majeure, et affiche cette commande pour chaque version majeure, l'une après l'autre.

Sur un serveur sans accès à internet, `npm run update` prend la version dans un bundle que `air-gap.sh` a enregistré sur une machine qui joint GitHub et Docker Hub : `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` le vérifie, charge ses images et fait passer les fichiers à cette version, sans `docker compose pull`. Quand `npm run update` ne peut pas joindre GitHub et n'a pas de bundle, il le dit et ne change rien. `IMAGE_REGISTRY` dans `config.env` récupère chaque image depuis votre propre registre plutôt que depuis Docker Hub. Voir [Docker Compose sans accès à internet](/docs/installation/air-gapped#docker-compose).

Un paramètre encore à une valeur par défaut qu'une version ultérieure a changée exprès n'est pas une valeur à vous : `npm run update` applique la nouvelle valeur par défaut, ou dit ce qui a changé là où la nouvelle valeur par défaut change ce que fait OneUptime, comme le liste [Paramètres dont la valeur par défaut a changé](/docs/installation/upgrading#paramètres-dont-la-valeur-par-défaut-a-changé). `ONEUPTIME_KEEP_OLD_DEFAULTS` dans `config.env` garde les paramètres qu'il nomme.

Avant de sauvegarder quoi que ce soit ou de récupérer une image, `npm run update` liste les changements incompatibles entre la version qui tourne et celle vers laquelle il passe, avec l'intitulé que leur donnent les notes de chaque version, et dans un terminal demande s'il faut continuer, comme le dit [Changements incompatibles entre les versions](/docs/installation/upgrading#changements-incompatibles-entre-les-versions).

### Passer PostgreSQL à une version majeure plus récente

Une nouvelle installation exécute PostgreSQL 17 : `npm start` définit `POSTGRES_VERSION=17` dans `config.env` avant le premier démarrage de PostgreSQL. Une installation dont le `config.env` n'a pas de `POSTGRES_VERSION`, comme toute installation faite avant, exécute PostgreSQL 15, qui arrive en fin de vie le 11 novembre 2027 : Santé OneUptime avertit à partir de six mois avant ce jour. PostgreSQL ne démarre pas sur des données qu'une autre version majeure a créées, donc une nouvelle image ne suffit pas : les données passent par un dump et une restauration, ce que fait `npm run upgrade-postgres`. Sauvegardez d'abord, puis exécutez-le dans le dossier `oneuptime` :

```bash
npm run backup
npm run upgrade-postgres
```

Il arrête OneUptime, fait un dump de la base avec PostgreSQL 15 dans le dossier des sauvegardes, démarre PostgreSQL 17 sur un nouveau volume, `oneuptime_postgres-17`, y restaure le dump et compte les lignes de chaque table des deux côtés. Quand elles correspondent, il définit `POSTGRES_VERSION=17` et `POSTGRES_VOLUME=postgres-17` dans `config.env` et démarre OneUptime sur PostgreSQL 17. Quand une étape échoue, il supprime le nouveau volume et redémarre OneUptime sur PostgreSQL 15 et le volume `oneuptime_postgres`, qui contiennent vos données comme avant.

- OneUptime est arrêté pendant qu'il s'exécute, aussi longtemps que prennent le dump et la restauration.
- Le disque doit avoir de la place pour le dump et pour une seconde copie de la base.
- Sur un serveur sans accès à Docker Hub, chargez d'abord l'image `postgres:17` avec `docker load`.
- Avec votre propre PostgreSQL (`DATABASE_HOST`), il ne change rien : mettez le vôtre à niveau comme le décrit son fournisseur.
- Le démarrage rapide autonome n'a pas de `npm run upgrade-postgres` : `compose.quickstart.yml` exécute PostgreSQL 15.

Le volume `oneuptime_postgres` et le dump restent. Une fois que OneUptime fonctionne sur PostgreSQL 17, supprimez le volume avec `docker volume rm oneuptime_postgres`. Après le passage, revenir à une version d'avant `POSTGRES_VERSION`, avec `npm run rollback` ou `ONEUPTIME_UPDATE_TO`, s'arrête sans rien changer : cette version démarrerait PostgreSQL 15 sur l'ancien volume, sans ce qui a été écrit depuis.

## Désinstaller OneUptime

Arrêtez OneUptime et supprimez ses conteneurs et son réseau :

```bash
npm run down
```

Vos données restent dans les volumes `oneuptime_postgres` et `oneuptime_clickhouse`, et le dossier `oneuptime` conserve `config.env` et vos sauvegardes. Pour supprimer aussi les données :

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

Supprimez ensuite le dossier `oneuptime`.

> [!CAUTION]
> `--volumes` supprime définitivement chaque moniteur, incident, utilisateur et toute la télémétrie. Sauvegardez d'abord si vous pourriez en avoir besoin.

Après `npm run upgrade-postgres`, les données de PostgreSQL sont dans le volume `oneuptime_postgres-17`, et `oneuptime_postgres` garde les données d'avant le passage jusqu'à ce que vous le supprimiez.

## Exploiter le démarrage rapide autonome

Ces étapes concernent le [démarrage rapide autonome](#démarrage-rapide-autonome-sans-clonage-sans-nodejs). Exécutez-les dans le dossier qui contient `compose.quickstart.yml`. Pour l'arrêter, exécutez `docker compose -f compose.quickstart.yml down` : ses données restent dans ses volumes, sauf si vous ajoutez `--volumes`, qui les supprime définitivement.

### Mettre à jour le démarrage rapide

Sauvegardez d'abord. Téléchargez ensuite à nouveau les deux fichiers dans le même dossier, où votre `.env` reste, récupérez les nouvelles images et démarrez-les :

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

Téléchargez le fichier à chaque fois : il porte les paramètres de chaque version et leurs valeurs par défaut, dont les nouvelles images ont besoin. Avant de passer à une nouvelle version majeure, lisez [Mise à niveau](/docs/installation/upgrading).

Le nouveau fichier apporte aussi chaque valeur par défaut qui a changé, pour chaque paramètre que votre `.env` omet, sans les avertissements que donne d'abord `npm run update` : [Paramètres dont la valeur par défaut a changé](/docs/installation/upgrading#paramètres-dont-la-valeur-par-défaut-a-changé) les liste. Si votre `.env` fait pointer le démarrage rapide vers un PostgreSQL à vous via TLS, OneUptime vérifie le certificat de la base de données à partir de la version qui suit la 18.4.0 (`DATABASE_SSL_REJECT_UNAUTHORIZED` vaut `true`), et ne se connecte pas quand la vérification échoue. Avant de mettre à jour, placez la CA qui l'a signé dans `DATABASE_SSL_CA` dans `.env`, sauf si c'est une CA publique, ou définissez-y `DATABASE_SSL_REJECT_UNAUTHORIZED=false` pour vous connecter sans le vérifier, comme avant.

Les migrations de base de données de la nouvelle version s'exécutent au démarrage de l'application : `up -d` les attend jusqu'à 20 minutes, et démarre `ingress`, `probe-1` et `global-runner` dès que l'application est prête. S'il s'arrête avec `dependency failed to start` alors que `docker compose -f compose.quickstart.yml logs app` indique encore `Still applying`, laissez la migration se terminer, puis relancez `docker compose -f compose.quickstart.yml up -d`.

Jusqu'à la 18.7, le démarrage rapide faisait tourner un Valkey, qui gardait les tâches en file d'attente et les approbations de flux de travail auxquelles personne n'avait encore répondu. La nouvelle version n'en a pas besoin. Quand vous mettez à jour depuis l'une de ces versions, elle reprend d'elle-même ce que l'ancien Valkey garde encore, et `up -d` laisse tourner ce conteneur pour cela. Une heure plus tard, supprimez le conteneur :

```bash
docker compose -f compose.quickstart.yml rm --stop --force valkey
```

Pour faire tourner malgré tout un Valkey avec le démarrage rapide, mettez `COMPOSE_PROFILES=ha` et `VALKEY_HOST=valkey` dans le `.env`, ou `COMPOSE_PROFILES=clamav,ha` si vous faites aussi tourner ClamAV. Il ne garde rien sur disque : quand il redémarre, les compteurs des limites de débit repartent donc de zéro. Mettez-y aussi `VALKEY_APPEND_ONLY=yes` pour qu'il les garde dans son volume `valkey`. Le ClamAV fourni ne démarre que si le `.env` contient `COMPOSE_PROFILES=clamav`, et OneUptime analyse les fichiers envoyés avec lui dès que `CLAMAV_HOST=clamav` y figure aussi.

Le nouveau fichier monte aussi le dossier `certs` à côté de lui dans l'ingress, et le fichier que désigne `TRUSTED_CA_CERTIFICATES_FILE` dans l'application, l'ingress, la sonde, le Runner global et le doctor, comme le fait l'installation complète : votre propre certificat et votre propre autorité de certification fonctionnent depuis le `.env`. Docker crée le dossier `certs`, vide, s'il n'existe pas. Si votre `.env` définit déjà `TRUSTED_CA_CERTIFICATES_FILE`, qui n'atteignait aucun conteneur jusque-là, mettez ce fichier en place avant la mise à jour : tant qu'il n'existe pas, `up -d` s'arrête avec le message de Docker `bind source path does not exist` avant de remplacer le moindre conteneur.

### Sauvegarder le démarrage rapide

PostgreSQL contient tout ce que vous configurez. Le démarrage rapide en garde les clés dans ses volumes `server-secrets` et `agent-secrets` : `ENCRYPTION_SECRET`, qui chiffre les mots de passe que OneUptime stocke, comme celui de votre serveur SMTP, le mot de passe de la base de données et la clé de la sonde. Sauvegardez la base de données et les clés ensemble, avec votre `.env` :

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

Quiconque possède `oneuptime-secrets.tar` peut lire ce que contient le dump : gardez les deux hors du serveur, là où vous seul pouvez les lire. La télémétrie de ClickHouse n'y figure pas. Sauvegardez chaque jour, par exemple avec cron, puis confirmez **Ce serveur est sauvegardé** dans Configuration du serveur de l'Admin Dashboard.

### Restaurer le démarrage rapide

Restaurez dans un démarrage rapide qui n'a jamais démarré : dans un dossier sur un autre serveur, ou dans un dossier d'un autre nom sur celui-ci, car Docker Compose nomme les volumes d'après le dossier. Placez-y les deux fichiers comme dans [Démarrage rapide autonome](#démarrage-rapide-autonome-sans-clonage-sans-nodejs), avec votre `.env`, `oneuptime.dump` et `oneuptime-secrets.tar`, puis exécutez :

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

Les clés reviennent avant la création de PostgreSQL : il est donc créé avec l'ancien mot de passe de la base de données, et OneUptime lit ce que l'ancien serveur a chiffré, dont votre mot de passe SMTP. Une sauvegarde se restaure sur la version de OneUptime qui l'a faite, ou sur une plus récente. Pour restaurer dans un démarrage rapide qui a déjà démarré, supprimez d'abord ses données avec `docker compose -f compose.quickstart.yml down --volumes`.

## Vérifier votre installation

Quand quelque chose ne fonctionne pas, lancez le doctor dans le dossier `oneuptime` :

```bash
npm run doctor
```

Il liste ce qui ne va pas, le plus grave en premier, chaque ligne avec la correction exacte, et se termine par **Everything looks right.** ou par le nombre de choses à corriger. Il vérifie chaque conteneur et affiche les dernières lignes du journal de ceux qui ne tournent pas, `config.env`, que `HOST` atteint ce serveur et qu'un proxy placé devant transmet le nom d'hôte et `X-Forwarded-Proto`, le certificat quand `PROVISION_SSL` est activé, et l'espace disque libre. Il demande aussi à OneUptime ce qu'il voit de lui-même : PostgreSQL, ClickHouse et Valkey, les migrations, les files d'attente, la télémétrie qu'il a acceptée puis perdue et les moments où il ne recevait rien dans la dernière journée, la télémétrie qu'il refuse maintenant parce que son tampon sur le disque, ou la mémoire de Valkey, est presque plein, si les horloges de PostgreSQL, ClickHouse et Valkey sont d'accord avec la sienne, la version, et les étapes de configuration du serveur, comme l'e-mail et les sondes. Une vérification de OneUptime qui n'a pas pu s'exécuter n'est jamais comptée comme réussie : celle dont la propre lecture a échoué, comme une requête qui a manqué de temps, est marquée ! avec la raison, et tant qu'une vérification n'a pas pu s'exécuter, le doctor se termine par le nombre de vérifications du serveur qui n'ont rien trouvé et le nombre de celles qui n'ont pas pu s'exécuter, jamais par **Everything looks right.** Chacune de ces vérifications dispose de quelques secondes, pour que OneUptime réponde dans les 10 que le doctor attend : une base de données qui accepte les connexions mais ne répond pas à temps est marquée ✗ comme trop lente, et une vérification qui a manqué de temps est marquée ! comme n'ayant pas pu s'exécuter. Quand OneUptime ne répond pas du tout au doctor, comme quand une base de données est bloquée, c'est aussi marqué ✗, avec la commande qui affiche le journal de l'application. Les lignes marquées • sont utiles à savoir sans être des erreurs, et ne sont pas comptées : quels produits sont désactivés sur ce serveur, et où cela a été choisi, et les vérifications qui n'ont pas pu s'exécuter parce qu'une base de données dont elles ont besoin ne répond pas. Un nom de `SERVER_PRODUCTS` que OneUptime ne connaît pas est marqué ! comme méritant un coup d'œil. `npm start` se termine par les mêmes vérifications et ne dit que ce qui demande votre attention. Le doctor avertit aussi quand Docker ne démarre pas au démarrage du serveur, si bien que OneUptime ne reviendrait pas après un redémarrage, et marque d'un • un serveur où il ne peut pas le savoir.

Quand un démarrage échoue, parce que Docker Compose n'a pas pu démarrer un conteneur ou que OneUptime n'a pas répondu à temps, `npm start` lance le doctor avant de s'arrêter : la dernière chose à l'écran est ce qui ne va pas, avec la correction. Il se termine quand même par une erreur, pour qu'un script qui exécute `npm start` s'arrête aussi. `npm run update` se termine par `npm start` : il en va donc de même pour une mise à jour.

Quand OneUptime n'est pas prêt, le doctor demande à l'application ce qu'elle voit d'elle-même depuis l'intérieur de son conteneur, pour que la réponse ne dépende pas de l'ingress. Quand l'application ne tourne pas, il vérifie plutôt chaque base de données depuis son propre conteneur : si PostgreSQL accepte le `DATABASE_PASSWORD` de `config.env`, et sinon pourquoi, si Valkey répond et à quel point il est plein, et si ClickHouse répond.

L'espace disque libre est vérifié là où Docker garde ses images et, depuis l'intérieur du conteneur de chaque base de données, sur le disque où se trouve son volume : un volume sur un autre disque et la machine virtuelle de Docker Desktop sont donc vérifiés aussi. Quand un disque est presque plein, la correction est `npm run cleanup`, qui supprime les images des versions antérieures de OneUptime qu'aucun conteneur n'utilise, et jamais un volume.

Un service qui tourne maintenant a pu s'arrêter et redémarrer pendant la nuit. Quand un conteneur a redémarré dans les dernières 24 heures, le doctor dit combien de fois, quand il a démarré pour la dernière fois et comment sa dernière exécution s'est terminée, avec les lignes qu'il a affichées dans la minute précédente. Quand il a été tué faute de mémoire, il nomme le paramètre de `config.env` qui dimensionne sa mémoire. Un service qui utilise plus de 90 % de la limite de mémoire de son conteneur mérite aussi un coup d'œil, avant d'être tué.

Les propres services de OneUptime - l'application, les sondes, le Runner et l'ingress - devraient tous exécuter une même version. Quand ce n'est pas le cas, comme une sonde restée sur l'image d'avant `npm run pull`, ou un `docker-compose.override.yml` qui donne à un service sa propre image, le doctor liste l'image, la version et l'ID d'image que chacun exécute, et dit si `npm start` les remet d'aplomb. Il le dit aussi quand Docker Compose démarrerait l'un d'eux sur une autre image que celle qu'il exécute : une image téléchargée depuis son démarrage, ou un autre `APP_TAG` dans `config.env`.

Pour voir aussi les erreurs récentes de chaque service, chacune avec le nom du service :

```bash
npm run doctor -- --logs
```

Il montre les erreurs de la dernière heure, chacune avec son heure. Pour remonter plus loin, ajoutez jusqu'où, comme `--since 6h` ou `--since 2d`, ou une date, comme `--since 2026-12-01`. Un message d'erreur de OneUptime qui donne une référence nomme la commande qui la trouve, avec la référence déjà remplie. Cette commande affiche chaque ligne qui nomme la référence, avec les lignes que son service a journalisées juste avant et juste après, sur les dernières 24 heures sauf si `--since` dit autre chose :

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

Pour laisser le doctor faire les corrections qu'il peut faire sans risque, lancez-le avec `--fix` :

```bash
npm run doctor -- --fix
```

Il corrige d'abord `config.env` comme le ferait `npm start` : une clé ou un mot de passe de stockage de données encore au secret factice de `config.example.env` reçoit sa propre valeur aléatoire. Il garde l'ancien fichier sous le nom `config.env.bak-<date>-<time>` et écrit le nouveau en entier ou pas du tout : un disque plein ne le laisse donc jamais à moitié écrit. Après ses vérifications, il nomme chaque autre correction qu'il peut faire, avec sa commande, et ne la fait que si vous répondez oui :

- démarrer un service qui s'est arrêté, ou qui n'a pas de conteneur ;
- recréer les services qui utilisent une valeur qu'il a changée dans `config.env` ;
- faire pointer les sondes fournies vers l'ingress, quand elles appellent un port sur lequel il n'est pas publié ;
- quand un disque est presque plein, supprimer les images des versions antérieures de OneUptime qu'aucun conteneur n'utilise.

Dans un script, `npm run doctor -- --fix --yes` les fait toutes sans demander. `--fix` ne change jamais `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` ni `SERVER_PRODUCTS`, ne supprime jamais un volume ni aucune donnée, n'exécute, ne saute ni n'annule jamais une migration, ne fait jamais passer OneUptime à une version plus ancienne, et ne fait jamais passer au profil faible RAM ni n'en fait sortir. Pour ces points, il dit quoi faire.

Il se termine avec le code `1` quand quelque chose marqué ✗ doit être corrigé, pour qu'un script puisse l'exécuter. L'Admin Dashboard montre ce que OneUptime voit de lui-même en haut de **Santé OneUptime**, et sur Kubernetes, `HelmChart/Public/diagnose.sh` l'affiche, puis vérifie l'adresse que les utilisateurs ouvrent et son certificat. Chaque ligne que OneUptime écrit dans ses journaux commence par l'heure à laquelle elle a été écrite, en UTC, et par son niveau. Une ligne écrite en répondant à une requête porte aussi la référence de cette requête, celle qu'un message d'erreur montre à la personne dont la requête a échoué : cherchez-la dans les journaux pour trouver chaque ligne de cette requête.

### Le lire depuis un script

Pour un script, une vérification planifiée ou un ticket de support, le doctor affiche son exécution sous la forme d'un seul document JSON, et se termine avec le même code que sans cette option :

```bash
npm run --silent doctor -- --json
```

`--silent` retire de la sortie les premières lignes de npm lui-même. Le document suit `Scripts/Install/DoctorReport.schema.json` dans le dossier `oneuptime` :

| Champ | Ce qu'il contient |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` pour `diagnose.sh` sur Kubernetes, ou `quickstart-doctor` pour le doctor du démarrage rapide autonome. |
| `version` | La version que OneUptime a dit exécuter, ou `null` quand il n'a pas répondu. |
| `checkedAt` | Quand le doctor s'est exécuté, en UTC. |
| `target` | Ce qu'il a vérifié : `kind` (`docker-compose`, `docker-compose-quickstart` ou `kubernetes`), avec le dossier et `HOST`, ou le contexte, le namespace, la release et l'hôte. |
| `findings` | Chaque constat : son `id`, son `level` (`fix`, `warn`, `note` ou `ok`), sa `source` (`server` pour ce que OneUptime a trouvé chez lui, `host` pour les propres vérifications du doctor), son `component`, son `title`, son `fix` (ou `null`) et ses `details`. |
| `skipped` | Chaque vérification qui n'a pas pu s'exécuter, avec la raison : son `id`, sa `source`, son `component`, son `title` et son `fix`. |
| `summary` | La ligne par laquelle le doctor se termine. |
| `exitCode` | `0`, `1` ou `2` : le code avec lequel il se termine. |

L'`id` de chaque constat, comme `disk-low` ou `setup-email`, reste le même d'une version à l'autre, quoi que disent ses mots : comparez donc sur lui, jamais sur `title`. Les propres constats de OneUptime gardent l'id que OneUptime leur donne. Tant que `schemaVersion` vaut `1`, des champs et des ids peuvent être ajoutés, et aucun n'est renommé ni supprimé.

Pour une tâche cron qui ne doit envoyer un e-mail que quand quelque chose ne va pas :

```bash
npm run --silent doctor -- --quiet
```

Il n'affiche rien quand tout va bien, et sinon ce qui demande votre attention, le plus grave d'abord, chaque point avec sa correction. `--fix` ne s'exécute pas avec `--json` ou `--quiet`, puisqu'il demande avant chaque correction, pas plus que `--bundle`, dont l'archive contient le rapport qu'ils n'affichent pas. Sur Kubernetes, `diagnose.sh --json` et `diagnose.sh --quiet` font de même, et sur le démarrage rapide autonome son doctor aussi, avec `-T` pour que Docker Compose ne lui donne pas de terminal : `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Surveiller OneUptime de l'extérieur

OneUptime prévient ses administrateurs principaux quand son e-mail, ses sondes ou ses bases de données tombent en panne, mais il les prévient de l'intérieur. Quand le serveur s'arrête, ou que PostgreSQL, Valkey ou les workers en arrière-plan s'arrêtent, rien à l'intérieur ne peut prévenir qui que ce soit. Surveillez-le donc aussi depuis un autre endroit : depuis OneUptime Cloud, depuis un second OneUptime, ou depuis n'importe quel service de surveillance de disponibilité.

### Envoyer un heartbeat

Un heartbeat est une requête que OneUptime envoie chaque minute tant qu'il va bien : PostgreSQL, ClickHouse et Valkey répondent, et un serveur prend ses tâches en arrière-plan. Quand l'un d'eux s'arrête, les requêtes s'arrêtent aussi, et celui qui les surveille en est informé.

1. Sur OneUptime Cloud ou un autre OneUptime, [créez un moniteur Requête entrante](/docs/monitor/incoming-request-monitor#créer-un-moniteur-de-requêtes-entrantes) qui passe hors ligne quand aucune requête n'arrive, comme dans [Alerter quand les appels cessent](/docs/monitor/incoming-request-monitor#marquer-hors-ligne-sil-ny-a-pas-de-heartbeat-en-10-minutes-un-interrupteur-de-lhomme-mort). Copiez son URL de heartbeat.
2. Placez l'URL dans `config.env` :

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Exécutez `npm start`.

Sur le démarrage rapide autonome, placez la même ligne dans le fichier `.env` à côté de `compose.quickstart.yml`, et relancez `docker compose -f compose.quickstart.yml up -d`.

Chaque requête est un POST de la version de OneUptime qu'exécute le serveur, et rien d'autre. Le haut de **Santé OneUptime** dans l'Admin Dashboard indique quand la dernière a été envoyée et ce que l'URL a répondu. Avec `SELF_HEARTBEAT_URL` vide, OneUptime n'en envoie aucune.

Si le projet du moniteur [exige un secret à chaque requête](/docs/monitor/incoming-request-monitor#exiger-un-secret-à-chaque-requête), ou si un autre service demande un jeton bearer, définissez aussi ce secret :

```bash title="config.env"
SELF_HEARTBEAT_SECRET=YOUR_SECRET
```

Chaque requête le porte alors, sous la forme `Authorization: Bearer`, et aucune autre adresse ne le reçoit. Sans secret, ou avec un mauvais, un tel projet répond `401`, et **Santé OneUptime** l'indique.

### Vérifier son adresse

`https://<HOST>/status/health` répond `200` tant que rien n'est à corriger dans **Santé OneUptime**, et `503` dès que quelque chose l'est, ou tant que OneUptime ne peut pas le dire. Il ne demande aucune connexion : il n'en dit donc pas plus que `ok`, `degraded` ou `unknown`. Pointez un moniteur HTTP dessus. Pour surveiller une partie à la fois :

| Adresse | Répond `200` tant que |
| --- | --- |
| `/status/health` | Rien n'est à corriger dans **Santé OneUptime**. |
| `/status/ready` | L'application est prête, et joint PostgreSQL. |
| `/status/database` | PostgreSQL répond. |
| `/status/global-cache` | Valkey répond, ou OneUptime tourne sans lui. |
| `/status/analytics-database` | ClickHouse répond. |

Une adresse ne répond que tant que le serveur répond : quand tout le serveur est arrêté, seul le silence du heartbeat le dit. Utilisez les deux.

Les tâches en arrière-plan de OneUptime vérifient ce qu'il voit de lui-même toutes les 5 minutes, et gardent ce qu'elles trouvent pendant 90 jours. **Santé OneUptime** montre la dernière vérification, avec depuis quand chaque problème est là et ce qui s'est résolu dans les dernières 24 heures, et sa page Historique montre les 30 derniers jours : quand chaque problème a commencé, quand il s'est résolu, et la part des vérifications de chaque jour qui n'ont rien trouvé à corriger. L'Historique montre aussi ce qui a changé sur le serveur : chaque processus `app` ou `worker` qui a démarré, avec la version qu'il exécute, chaque changement de version, chaque exécution de migration, et chaque enregistrement des paramètres du serveur, avec les noms des paramètres et qui les a enregistrés, jamais leurs valeurs. Un problème qui a commencé dans les 2 heures suivant un changement de version, un changement de paramètres ou une exécution de migration est montré avec lui. Si la dernière vérification date de plus de 15 minutes, les deux pages le disent : vérifiez que le service `app`, ou le service `worker` de la surcharge montée en charge, tourne. Le bouton Revérifier de la page, `npm run doctor` et `diagnose.sh` vérifient toujours sur-le-champ.

Au démarrage, l'application attend PostgreSQL jusqu'à ce qu'il réponde, au lieu de redémarrer. ClickHouse et, si elle en utilise un, Valkey ont quelques secondes pour répondre. Elle démarre ensuite sans eux : les moniteurs, les incidents et les alertes d'astreinte continuent, et `/status/ready` et **Santé OneUptime** indiquent celui qui manque. À chaque nouvel essai, son journal indique lequel elle attend, pourquoi, et quoi vérifier. Le doctor affiche la même cause :

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Corrigez ce que la ligne indique, puis lancez `npm start`. Pour que l'application s'arrête plutôt au bout d'un certain temps, réglez `DATASTORE_BOOT_WAIT_TIMEOUT_MS` dans `config.env` sur ce temps en millisecondes.

Une erreur que le code de l'application ne gère pas (une panic) met fin à la requête ou à la tâche dans laquelle elle s'est produite, et l'application continue de fonctionner : la requête reçoit une erreur en réponse, et la tâche est retentée comme toute tâche qui a échoué. C'est seulement quand l'erreur met fin à une partie dont l'application ne peut se passer, comme celle qui prend les tâches en file d'attente, que l'application termine ce qu'elle peut pendant 10 secondes au plus et s'arrête avec le code 1, et Docker la redémarre. Son journal contient une ligne avec `panicked at`, qui dit où dans le code l'erreur s'est produite. `npm run doctor -- --logs` l'affiche.

## Dépannage

Commencez par `npm run doctor` : il nomme la plupart des problèmes ci-dessous, avec leur correction.

Quand vous demandez de l'aide, dans une issue GitHub ou sur [oneuptime.com/support](https://oneuptime.com/support), joignez l'unique archive que `npm run doctor -- --bundle` écrit dans le dossier `oneuptime`, `oneuptime-support-<host>-<UTC time>.tar.gz`. Elle contient ce que dit le doctor, `docker compose ps`, l'état de chaque conteneur selon `docker inspect`, les 1 000 dernières lignes du journal de chaque service, `config.env` avec la valeur de chaque secret remplacée par `[redacted]`, et les versions de OneUptime, de Docker et des images ; quand OneUptime répond, son propre paquet de support et ses vérifications aussi. Elle est écrite même quand OneUptime est arrêté, vous seul pouvez la lire, et elle n'est envoyée nulle part : vous la joignez vous-même. Les journaux peuvent tout de même nommer vos utilisateurs et ce qu'ils surveillent : lisez-la donc avant de la partager.

:::details npm start s'arrête avant de démarrer OneUptime
`npm start` vérifie d'abord le serveur et s'arrête sur tout ce qui empêcherait OneUptime de fonctionner : Docker ou son plugin Compose absent, Docker arrêté ou hors de portée de votre utilisateur, un port occupé par un autre programme, ou un `HOST` qu'aucun navigateur ne peut ouvrir. Chaque ligne marquée ✗ dit quoi changer. Corrigez-le, puis relancez `npm start`. Si une vérification se trompe sur votre serveur, démarrez sans les vérifications :

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details Docker indique "permission denied" quand vous lancez npm start
Votre utilisateur ne peut pas joindre le démon Docker. Ajoutez-le au groupe `docker`, puis déconnectez-vous et reconnectez-vous :

```bash
sudo usermod -aG docker $USER
```
:::

:::details L'ingress ne peut pas démarrer car le port 80 ou 443 est occupé
Un autre programme du serveur, souvent un serveur web, occupe le port. `npm start` vérifie les ports avant de démarrer quoi que ce soit, et nomme le conteneur qui en occupe un quand Docker l'exécute. Arrêtez ce programme, ou déplacez l'ingress sur d'autres ports et placez le programme devant OneUptime comme décrit dans [Utiliser votre propre reverse proxy](#utiliser-votre-propre-reverse-proxy).
:::

:::details npm start se termine par "Maximum retries reached"
`npm start` lance le doctor quand il se termine de cette façon, et affiche ce qu'il trouve sous le message : le service qui n'est pas prêt, les dernières lignes de son journal, et la correction. Pour le relancer, dans le dossier `oneuptime` :

```bash
npm run doctor
```

La vérification qui termine `npm start` a abandonné avant que OneUptime ne réponde. Le premier démarrage peut durer plus longtemps que l'attente de la vérification, pendant le téléchargement des images et la création des bases. Une mise à niveau aussi, pendant l'exécution des migrations de base de données : le journal de l'application dit laquelle tourne, toutes les 30 secondes tant qu'une migration dure, et si elle attend un verrou. Laissez-la se terminer, car redémarrer OneUptime annule la migration en cours et le démarrage suivant la relance. Regardez ce qui tourne et lisez les logs :

```bash
npm run ps
npm run logs
```

Une fois chaque conteneur démarré, relancez la vérification avec `npm run status-check`. Elle vérifie l'ingress là où `ONEUPTIME_HTTP_PORT` le publie, adresse et port, comme `127.0.0.1:8080`, avec le nom d'hôte `localhost`, comme le ferait un navigateur sur le serveur. Avec `PROVISION_SSL=true`, elle vérifie aussi `HOST` en HTTPS, là où `STATUS_PAGE_HTTPS_PORT` publie l'ingress.
:::

:::details Le navigateur affiche "OneUptime n'est pas configuré pour cette adresse"
Vous avez ouvert OneUptime à une autre adresse que son `HOST`, par exemple l'adresse IP du serveur alors que `HOST` vaut encore `localhost`. La page affiche la ligne `HOST` correspondant à l'adresse ouverte, avec un bouton qui la copie : mettez cette ligne dans `config.env`, puis lancez `npm start`. Si vous avez ouvert l'adresse de `HOST` et que la page dit que votre proxy ne l'a pas transmise, réglez le proxy pour qu'il transmette le nom d'hôte demandé par le navigateur : Caddy le fait par défaut, Nginx avec `proxy_set_header Host $host;` et Apache avec `ProxyPreserveHost On`.
:::

:::details Certaines pages se chargent, mais les mises à jour en direct ou les envois échouent
Ouvrez OneUptime à l'adresse indiquée dans `HOST`. L'ingress achemine les requêtes selon le nom d'hôte : seuls `HOST` et `localhost` atteignent toute l'application, et tout autre nom, comme l'adresse IP du serveur, est traité comme un domaine de page de statut. Réglez `HOST` sur le nom qu'on utilise, puis lancez `npm start`.
:::

:::details L'inscription ou la connexion échoue avec "Page not found"
La page d'inscription se charge, mais l'inscription échoue avec `Page not found - /identity/signup`, et la connexion avec `Page not found - /identity/login`. La requête a atteint OneUptime sous un autre nom d'hôte que `HOST`, donc l'ingress l'a acheminée comme le domaine personnalisé d'une page de statut, où l'inscription et la connexion de OneUptime lui-même ne sont pas servies. Vérifiez ces deux points :

- `HOST` est l'adresse que les gens ouvrent, avec son port s'ils en utilisent un, par exemple `oneuptime.example.com:8080`. Lancez `npm start` après l'avoir modifié.
- Un proxy placé devant OneUptime transmet le nom d'hôte demandé par le navigateur. Caddy le fait par défaut, Nginx avec `proxy_set_header Host $host;` comme dans [Utiliser votre propre reverse proxy](#utiliser-votre-propre-reverse-proxy), et Apache avec `ProxyPreserveHost On`.
:::

:::details Le navigateur avertit au sujet du certificat après avoir défini PROVISION_SSL
Jusqu'à ce que Let's Encrypt émette le certificat, l'ingress sert un certificat auto-signé temporaire. Si l'avertissement persiste plus de quelques minutes, vérifiez que :

- `HOST` est un nom de domaine, pas une adresse IP ni `localhost`.
- L'enregistrement DNS du domaine pointe vers ce serveur.
- Le port 80 est joignable depuis Internet, pour que Let's Encrypt puisse valider le domaine.

Quand une commande échoue, l'application journalise une erreur qui commence par `CoreSSL:EnsurePrimaryHostCertificate`, suivie sur la même ligne de la raison donnée par Let's Encrypt et de ce qu'il faut faire :

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details La sonde intégrée affiche Déconnecté après le changement de port de l'ingress
L'Admin Dashboard liste la sonde sous **Paramètres > Partagé avec tous les projets > Sondes globales**. Elle joint OneUptime à `GLOBAL_PROBE_1_ONEUPTIME_URL`, qui vaut `http://localhost` (port 80) par défaut. `npm start` la déplace sur le port de l'ingress tant qu'elle pointe vers `localhost`. Si vous l'avez réglée sur une autre adresse, ou avez démarré OneUptime avec la Docker CLI, réglez-la sur le nouveau port de l'ingress, par exemple `http://localhost:8080`, et redémarrez OneUptime.
:::

:::details Santé OneUptime indique que des requêtes PostgreSQL attendent un verrou
**Santé OneUptime** compte les requêtes qui attendent un verrou depuis plus de 30 secondes, et nomme la session qui le détient : son ID de processus, son application, son utilisateur, son adresse et son état, comme `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`. Cinq de ces attentes sont un point à corriger, et une attente de plus de 5 minutes mérite un coup d'œil. L'attente d'un des verrous consultatifs de OneUptime lui-même ne compte jamais : un réplica en attend un pendant qu'un autre exécute les migrations, et les écritures soumises aux limites d'un projet passent à tour de rôle exprès.

La cause habituelle est une session restée dans une transaction, comme un `psql` laissé ouvert après `BEGIN`. Mettez-y fin avec l'ID de processus que nomme le constat. Sa transaction ouverte est annulée :

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Ne mettez jamais fin à une session qui exécute une migration : le constat indique quand la session qui détient le verrou exécute l'une de celles de OneUptime, et les requêtes reprennent une fois qu'elle est terminée.
:::

:::details Santé OneUptime indique qu'une transaction PostgreSQL est ouverte depuis des heures
Les propres sessions de OneUptime ne peuvent pas garder une transaction ouverte longtemps. Un autre client de sa base le peut : un `psql` laissé ouvert après `BEGIN`, un long `pg_dump`, un outil de reporting, une transaction préparée que personne n'a validée, ou un slot de réplication dont le standby ou le consommateur a pris du retard. Le vacuum ne peut pas supprimer une ligne qu'une telle transaction peut encore voir : les tables et leurs index grossissent et les requêtes ralentissent.

**Santé OneUptime** nomme ce qui garde une transaction ouverte depuis plus d'une heure : la session, avec son ID de processus, son application, son utilisateur, son adresse et son état ; la transaction préparée, avec son gid ; ou le slot de réplication. Au-delà de 6 heures, ou dès qu'il retient le vacuum de plus de 100 millions d'identifiants de transaction, c'est un point à corriger. Une sauvegarde ou une restauration, comme le `pg_dump` de `npm run backup`, est signalée comme telle : laissez-la se terminer sauf si elle est bloquée. Ne mettez jamais fin à une session qui exécute une migration OneUptime.

Mettez fin à une session avec l'ID de processus que nomme le constat. Sa transaction ouverte est annulée :

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Santé OneUptime nomme aussi une table de plus d'un million de lignes mortes, plus d'un cinquième de ses lignes vivantes, que le vacuum n'a pas nettoyée depuis un jour. Une fois que plus rien ne retient le vacuum, nettoyez la table que nomme le constat :

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Si cela se reproduit, vérifiez que l'autovacuum est activé, pour PostgreSQL et pour cette table.
:::

:::details Santé OneUptime indique que PostgreSQL, ClickHouse ou Valkey ne répond pas
**Santé OneUptime** dit pourquoi, avec la première ligne de l'erreur : la connexion a été refusée, le nom d'hôte ne se résout pas, TLS a échoué, l'authentification a échoué, la base de données n'existe pas, le magasin de données a tous les clients qu'il autorise, il est encore en train de démarrer, ou il ne peut pas écrire sur son disque. La correction nomme les paramètres de `config.env` à changer, comme `DATABASE_PASSWORD` pour un mot de passe PostgreSQL erroné, puis `npm start`. Un mot de passe ou une chaîne de connexion présents dans l'erreur ne sont jamais affichés.

PostgreSQL peut répondre alors que les requêtes de OneUptime échouent : chaque connexion du propre pool de OneUptime est occupée, par des requêtes lentes ou bloquées, si bien que chaque requête en attend une et échoue. Santé OneUptime ouvre alors une connexion à lui, hors du pool, et indique que le pool est plein alors que PostgreSQL répond. Ses attentes de verrous et ses transactions longues PostgreSQL nomment les sessions qui gênent : mettez-y fin d'abord. Un pool qui était plein au début et à la fin de la vérification, avec des requêtes en attente, mérite un coup d'œil même si ses requêtes passent encore.

Le pool de chaque conteneur contient `DATABASE_MAX_OPEN_CONNECTIONS` connexions, 50 par défaut. Si OneUptime en a besoin de plus, augmentez-le dans `config.env` dans la limite de `max_connections` de PostgreSQL (`POSTGRES_MAX_CONNECTIONS`, 500 par défaut), avec de la place pour le pool de chaque conteneur, puis exécutez `npm start`.
:::

:::details Le disque de PostgreSQL se remplit
Le PostgreSQL fourni garde ses données dans le volume `postgres`, sur le disque du serveur lui-même, que la vérification du disque de ClickHouse surveille déjà. Quand PostgreSQL a son propre disque, définissez `POSTGRES_VOLUME_SIZE_BYTES` dans `config.env` sur sa taille (`500G`, `500Gi`, ou des octets) et exécutez `npm start` : **Santé OneUptime** indique alors à quel point il est plein, en comptant chaque base de données et le WAL ; il mérite un coup d'œil à partir de 80 % utilisés et c'est un point à corriger à partir de 90 %, et **Santé > Capacité** envoie aussi un e-mail aux administrateurs principaux. Définissez-le de nouveau quand vous agrandissez le disque.

Un slot de réplication que rien n'utilise (un standby qui a été retiré, un outil de sauvegarde ou de capture des changements qui s'est arrêté) conserve chaque segment WAL depuis sa dernière utilisation. Santé OneUptime nomme celui qui en conserve plus de 1 Go, avec la commande qui le supprime. Ne le supprimez que lorsque plus rien n'en a besoin :

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Quand PostgreSQL refuse une écriture parce que son disque est plein, Santé OneUptime le signale pendant 10 minutes après la dernière, que la taille soit définie ou non, et, dès que PostgreSQL ne répond plus, indique que son disque l'a arrêté.
:::

:::details Il vous faut les lignes DEBUG d'un service
Dans l'Admin Dashboard, ouvrez **Santé OneUptime > Journaux de diagnostic** et augmentez le niveau de journalisation d'un service : l'application, le worker (et avec lui les workers critiques), le telemetry writer, les sondes globales ou le Runner global. Choisissez un niveau et une durée : 15 minutes, 1 heure ou 4 heures. Rien ne redémarre : ce que vous déboguez reste donc tel quel. L'application, le worker et le telemetry writer journalisent à ce niveau en moins de 10 secondes ; les sondes fournies et le Runner global le font dès leur prochain signalement, en moins d'une minute. Chacun revient de lui-même à `LOG_LEVEL` quand le temps est écoulé, ou quand vous choisissez **Revenir à LOG_LEVEL maintenant**. **Journal de santé** enregistre qui a augmenté quel niveau, et quand il est revenu. Les lignes DEBUG peuvent contenir des données sensibles : n'augmentez donc le niveau que le temps nécessaire.

Pour garder un service à un niveau qui lui est propre, définissez sa variable dans `config.env` et exécutez `npm start` : `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` ou `GLOBAL_RUNNER_LOG_LEVEL`, et avec `docker-compose.scale.yml`, `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` et `TELEMETRY_WRITER_LOG_LEVEL`. Vide, chacun suit `LOG_LEVEL`.
:::

:::details Un message d'erreur donne une référence
La référence, comme `1a2b3c4d`, est le début de l'id de la requête qui a échoué, et la réponse de OneUptime à cette requête nomme l'id entier dans son en-tête `X-Request-Id`. L'ingress et l'application écrivent tous deux l'id sur leurs lignes de la requête : l'ingress à la fin de sa ligne d'accès, sous la forme `req=` suivi de l'id, et l'application après l'heure et le niveau de chaque ligne qu'elle écrit en répondant, sous la forme `[ref 1a2b3c4d]`. Pour une requête qui a échoué, l'application écrit aussi une ligne qui dit de quelle requête il s'agissait et ce qui s'est mal passé : une recherche de la référence dans les deux journaux montre donc ce qui a échoué et pourquoi :

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i 1a2b3c4d
```

Avec `LOG_FORMAT=json`, chaque ligne de l'application porte la référence dans son champ `reference`, et l'id entier dans `requestId`.

Un proxy placé devant OneUptime peut envoyer son propre id dans `X-Request-Id`, pour que ses journaux nomment la même requête. OneUptime garde un id qui commence par huit chiffres hexadécimaux et se poursuit avec jusqu'à 120 lettres, chiffres, points, tirets, tirets bas ou deux-points, comme un UUID, et remplace tout autre id par le sien.
:::

## Étapes suivantes

:::cards
- [Terminer la configuration du serveur](/docs/installation/self-hosting-guide#terminer-la-configuration-du-serveur): L'e-mail, puis les SMS et les appels, chacun avec un test.
- [Démarrage rapide](/docs/introduction/quickstart): Votre premier moniteur, votre première politique d'astreinte et votre première page de statut.
- [Mettre à niveau OneUptime](/docs/installation/upgrading): Ce que chaque version majeure demande de votre part.
- [Architecture auto-hébergée](/docs/self-hosted/architecture): Comment les composants s'assemblent.
:::
