# Agent Proxmox

L'agent Proxmox de OneUptime surveille un cluster Proxmox VE : ses nœuds, ses VM QEMU, ses conteneurs LXC, son stockage, l'état HA, la couverture des sauvegardes et la réplication. Il lit le cluster via l'API Proxmox VE avec un jeton en lecture seule et envoie ce qu'il trouve à OneUptime, où le cluster apparaît avec ses nœuds, ses invités et son stockage. Sur Proxmox VE 9 et les versions ultérieures, les nœuds peuvent aussi pousser eux-mêmes leurs métriques, sans rien installer. Les [moniteurs Proxmox](/docs/monitor/proxmox-monitor) déclenchent des alertes à partir de ce qui arrive.

:::cards
- [Choisir le mode de connexion](#choisir-le-mode-de-connexion): L'agent, ou le push propre à Proxmox VE 9.
- [Installer l'agent](#installer-lagent): Un jeton d'API, puis le script d'installation ou Docker Compose.
- [Résultats des sauvegardes](#envoyer-les-notifications-de-proxmox-ve): Les notifications propres à Proxmox VE, envoyées avec deux commandes.
- [Push natif](#alternative-sans-installation-push-opentelemetry-natif-de-proxmox-ve-9): Proxmox VE 9 envoie lui-même ses métriques.
- [Dépannage](#dépannage): Un script de diagnostic, et les problèmes habituels.
:::

## Fonctionnement

L'agent est un ensemble de conteneurs que vous exécutez avec Docker Compose sur une machine : [prometheus-pve-exporter](https://github.com/prometheus-pve/prometheus-pve-exporter) lit l'API Proxmox VE sur le port 8006, un OpenTelemetry Collector collecte l'exporteur toutes les 30 secondes et appose le nom de votre cluster sur chaque métrique, et l'agent IA Proxmox permet à OneUptime AI de lire le cluster pendant qu'elle enquête. Le push natif de Proxmox VE 9 envoie plutôt les métriques de chaque nœud directement à OneUptime.

```mermaid title="Deux façons d'amener un cluster dans OneUptime"
flowchart TB
    api["API Proxmox VE<br/>(port 8006)"]
    nodes["Chaque nœud,<br/>Proxmox VE 9+"]
    exporter["pve-exporter"] -->|"lit avec un jeton<br/>PVEAuditor"| api
    collector["Collecteur"] -->|"collecte toutes<br/>les 30 secondes"| exporter
    collector -->|"OTLP"| oneuptime["OneUptime"]
    nodes -->|"push natif,<br/>sans agent"| oneuptime
```

Le cluster s'enregistre avec ses premières données, sous le nom que l'agent appose sur chaque métrique en tant que `proxmox.cluster.name`.

## Choisir le mode de connexion

| | L'agent | Push natif |
| --- | --- | --- |
| Proxmox VE | Toute version prise en charge | 9.0 ou ultérieure |
| À installer | Docker Compose sur une machine | Rien : un serveur de métriques dans l'interface web de Proxmox |
| Nœuds, invités et stockage | Oui | Oui |
| État HA, démarrage au boot, couverture des sauvegardes et réplication | Oui | Non |
| Résultats des sauvegardes, nœuds isolés et réplications en échec, depuis les notifications de Proxmox VE (8.3 ou ultérieure) | Oui | Oui |
| Agent IA Proxmox | Oui | Non |

Les modèles **HA Resource in Error State**, **Guest Down**, **Guest Not Backed Up**, **Backup Running Too Long** et **Replication Failing** nécessitent l'agent. Utilisez l'un ou l'autre pour un cluster : exécuter les deux signale chaque ressource deux fois.

## Avant de commencer

- Docker Engine 20.10 ou ultérieur avec le plugin Docker Compose v2, sur une machine qui peut joindre l'API Proxmox VE de chaque nœud sur le port 8006.
- Un shell root sur n'importe quel nœud Proxmox VE, ou l'interface web de Proxmox, pour créer un jeton d'API.
- Une clé d'ingestion. Créez-en une sous **Paramètres du projet → Télémétrie & APM → Clés d'ingestion** et copiez sa valeur.
- Du HTTPS sortant de cette machine vers votre URL OneUptime.

### Où exécuter l'agent

L'agent interroge l'API Proxmox VE sur le réseau : il n'a donc pas besoin de résider sur un nœud du cluster, et il ne le devrait pas. Exécutez-le sur une machine qui survit à la panne d'un nœud (une petite VM de supervision sur un matériel distinct, un hôte d'administration ou une VM que Proxmox HA redémarre sur un autre nœud). Il lit le cluster sur `PVE_HOST` et, quand ce nœud tombe, sur le nœud suivant de `PVE_NODES` : il n'a donc besoin d'aucune IP virtuelle (voir [Quand un nœud tombe](#quand-un-nœud-tombe)). `PVE_NODES` liste chaque nœud à sa propre adresse, jamais une IP virtuelle (voir [Ce que collecte l'agent](#ce-que-collecte-lagent)). La seule exception est le pipeline optionnel des journaux journald, qui doit s'exécuter sur un nœud Proxmox VE (voir [Envoyer les journaux des services Proxmox](#optionnel-envoyer-les-journaux-des-services-proxmox)).

## Installer l'agent

:::steps
### Créer un jeton d'API en lecture seule

L'agent lit le cluster avec un jeton d'API doté du rôle **PVEAuditor**, qui peut lire et rien d'autre.

:::tabs
@tab Shell
En tant que root sur n'importe quel nœud Proxmox VE :

```bash
pveum user add monitoring@pam
pveum acl modify / --roles PVEAuditor --users monitoring@pam
pveum user token add monitoring@pam oneuptime --privsep 1
pveum acl modify / --roles PVEAuditor --tokens 'monitoring@pam!oneuptime'
```

La première commande n'échoue, sans conséquence, que si `monitoring@pam` existe déjà : les jetons d'API portent leur propre secret, l'utilisateur n'a donc besoin ni de mot de passe ni de compte système. `pveum user token add` affiche le secret du jeton une seule fois ; l'ID du jeton est `monitoring@pam!oneuptime`.
@tab Interface web de Proxmox
1. Allez dans *Datacenter → Permissions → API Tokens* et cliquez sur **Add**.
2. Choisissez (ou créez) un utilisateur, donnez au jeton un ID comme `oneuptime`, et laissez **Privilege Separation** cochée.
3. Copiez l'ID du jeton (`user@realm!tokenname`) et le secret : le secret n'est affiché qu'une seule fois.
4. Sous *Datacenter → Permissions*, ajoutez deux fois le rôle **PVEAuditor** sur le chemin `/` : une fois en tant que **API Token Permission** pour le jeton, une fois en tant que **User Permission** pour son utilisateur.
:::

Le rôle va sur l'utilisateur comme sur le jeton, car un jeton à privilèges séparés n'obtient que les permissions que son utilisateur possède aussi. Il doit se trouver sur le chemin racine `/`, car l'exporteur lit chaque objet nœud, invité et stockage : un chemin plus restreint masque le reste du cluster et échoue avec `401`/`403 Permission check failed (/, Sys.Audit)`.

### Installer et démarrer l'agent

Chaque instance de OneUptime sert le script d'installation et les fichiers de l'agent de sa propre version : les commandes ci-dessous les téléchargent depuis `https://oneuptime.com`, donc sur une instance auto-hébergée, remplacez cette adresse par votre URL. Le script d'installation est d'abord enregistré sous `install.sh`, pour que vous puissiez le lire avant de l'exécuter.

:::tabs
@tab install.sh
Téléchargez le script d'installation et exécutez-le sur la machine qui hébergera l'agent :

```bash
curl -fsSL https://oneuptime.com/install/proxmox-agent -o install.sh
bash install.sh
```

Le script demande votre URL OneUptime, la clé d'ingestion, un nom pour le cluster, l'hôte de l'API Proxmox VE, s'il faut exécuter l'exporteur fourni, l'ID et le secret du jeton, ainsi que l'adresse de chaque nœud (il propose la liste du cluster lui-même dès qu'il a le jeton) — puis si l'[agent IA](#agent-ia) peut appliquer des corrections et, si oui, un jeton qui lui est propre et les invités qu'il ne doit jamais modifier. Il s'installe dans `/opt/oneuptime-proxmox-agent`, écrit un fichier `.env` en `0600` et démarre l'agent avec Docker Compose. Relancer le script réutilise tout le contenu de ce `.env` au lieu de poser de nouveau les questions, et c'est ainsi que vous [mettez à jour l'agent](#mettre-à-jour-lagent).
@tab Docker Compose
Téléchargez `docker-compose.yml` et `otel-collector-config.yaml` depuis votre OneUptime dans un nouveau dossier :

```bash
mkdir oneuptime-proxmox-agent && cd oneuptime-proxmox-agent
curl -fsSLO https://oneuptime.com/install/proxmox-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/proxmox-agent/otel-collector-config.yaml
```

Créez un fichier `.env` à côté. Il contient le secret du jeton : gardez-le privé avec `chmod 600 .env` :

```bash title=".env"
ONEUPTIME_URL=YOUR_ONEUPTIME_URL
ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
PROXMOX_CLUSTER_NAME=my-proxmox-cluster
PVE_HOST=192.168.1.10
PVE_NODES=[192.168.1.10,192.168.1.11,192.168.1.12]
PVE_API_TOKEN_ID=monitoring@pam!oneuptime
PVE_API_TOKEN_SECRET=your-token-secret
COMPOSE_PROFILES=pve-exporter
PROXMOX_AGENT_CONTAINER_NAME=oneuptime-proxmox-agent
PROXMOX_PVE_API_FAILOVER_CONTAINER_NAME=oneuptime-pve-api-failover
PROXMOX_PVE_EXPORTER_CONTAINER_NAME=oneuptime-pve-exporter
PROXMOX_AI_AGENT_CONTAINER_NAME=oneuptime-proxmox-ai-agent
```

`PVE_NODES` liste chaque nœud à sa propre adresse, entre crochets, et `COMPOSE_PROFILES=pve-exporter` démarre aussi l'exporteur fourni. Démarrez l'agent :

```bash
docker compose up -d
```
:::

Vous utilisez déjà prometheus-pve-exporter ? Répondez **n** lorsque le script demande s'il faut exécuter celui qui est fourni, ou retirez `COMPOSE_PROFILES` de `.env`, et pointez l'agent vers le vôtre (`host:port`, sans schéma, une adresse que le conteneur de l'agent peut joindre : `localhost` désigne le conteneur lui-même). Gardez `PVE_API_TOKEN_ID` et `PVE_API_TOKEN_SECRET` si vous utilisez l'[agent IA](#agent-ia), qui appelle l'API avec ce jeton :

```bash
PVE_EXPORTER_URL=your-exporter-host:9221
```

### Vérifier que l'agent s'exécute

```bash
docker compose ps
docker logs -f oneuptime-proxmox-agent
```

`docker compose ps` liste le collecteur (`oneuptime-proxmox-agent`), le basculement de nœud (`oneuptime-pve-api-failover`), l'exporteur fourni (`oneuptime-pve-exporter`, sauf si vous utilisez le vôtre) et l'agent IA (`oneuptime-proxmox-ai-agent`). Les journaux du collecteur doivent afficher cette ligne une fois qu'il a démarré :

```text
Everything is ready. Begin running and processing data.
```

### Trouver le cluster dans OneUptime

Ouvrez **Produits → Infrastructure → Proxmox → Tous les clusters**. Le cluster apparaît sous son `PROXMOX_CLUSTER_NAME` environ une minute après la première collecte, avec ses nœuds, ses invités et son stockage. Sa page **Topologie** les dessine sur une seule carte : voir [Topologie](/docs/telemetry/topology#ouvrir-la-carte-propre-à-une-ressource).
:::

## Variables d'environnement

Le script d'installation les écrit dans `/opt/oneuptime-proxmox-agent/.env` ; une installation Docker Compose les lit dans le `.env` situé à côté de `docker-compose.yml`. Après en avoir modifié une, exécutez `docker compose up -d` dans ce dossier.

| Variable | Obligatoire | Description |
| --- | --- | --- |
| `ONEUPTIME_URL` | Oui | Votre URL OneUptime, comme `https://oneuptime.com` ou votre instance auto-hébergée. Utilisez `http://` et son port si l'instance ne parle que HTTP. |
| `ONEUPTIME_INGESTION_KEY` | Oui | La clé d'ingestion de **Paramètres du projet → Télémétrie & APM → Clés d'ingestion**. |
| `PROXMOX_CLUSTER_NAME` | Oui | Le nom du cluster dans OneUptime, apposé sur chaque métrique comme attribut de ressource `proxmox.cluster.name`. Gardez-le stable : le modifier plus tard enregistre un second cluster. Par défaut `proxmox-cluster`. |
| `PVE_HOST` | Oui | Le nœud sur l'API Proxmox VE duquel l'exporteur lit le cluster et qu'interroge l'agent IA, comme `192.168.1.10`. Tant que son API ne répond pas, tous deux utilisent le nœud suivant de `PVE_NODES` qui répond. |
| `PVE_NODES` | Sur un cluster | L'adresse d'API propre à chaque nœud, séparée par des virgules et entre crochets, comme `[192.168.1.10,192.168.1.11,192.168.1.12]`. L'exporteur ne lit le démarrage au boot, la réplication et l'abonnement que pour le nœud qu'il interroge, donc chaque nœud est interrogé à tour de rôle, et l'agent lit le cluster sur le suivant d'entre eux quand `PVE_HOST` tombe. Par défaut `PVE_HOST` seul, ce qui suffit pour un nœud unique. |
| `PVE_EXPORTER_URL` | Non | L'adresse (`host:port`, sans schéma) de prometheus-pve-exporter. Par défaut l'exporteur fourni, `pve-exporter:9221`. |
| `PVE_API_TOKEN_ID` | Exporteur fourni ou agent IA | L'ID complet du jeton d'API Proxmox, comme `monitoring@pam!oneuptime`. L'agent IA lit l'API avec lui, sauf s'il dispose de son propre jeton (`ONEUPTIME_AI_PVE_API_TOKEN_ID` / `ONEUPTIME_AI_PVE_API_TOKEN_SECRET`). |
| `PVE_API_TOKEN_SECRET` | Exporteur fourni ou agent IA | Le secret du jeton d'API Proxmox. |
| `PVE_VERIFY_SSL` | Non | Vérifier le certificat TLS de l'API Proxmox (l'exporteur et l'agent IA). Par défaut `false`, car Proxmox est livré avec des certificats auto-signés. |
| `COMPOSE_PROFILES` | Non | À définir sur `pve-exporter` pour démarrer le conteneur de l'exporteur fourni. |
| `PROXMOX_AGENT_CONTAINER_NAME` | Non | Le nom du conteneur du collecteur. Par défaut `oneuptime-proxmox-agent`. L'agent d'un deuxième cluster sur la même machine a besoin de ses propres noms : voir [Surveiller plusieurs clusters](#surveiller-plusieurs-clusters). Le script d'installation nomme les conteneurs d'un nouvel agent d'après son dossier, sauf si vous les définissez, et les conserve quand vous relancez le script. |
| `PROXMOX_PVE_API_FAILOVER_CONTAINER_NAME` | Non | Le nom du conteneur du sidecar de basculement d'API. Par défaut `oneuptime-pve-api-failover`, et pour un deuxième agent un nom à côté de celui de son collecteur, par exemple `oneuptime-pve-api-failover-cluster2`. |
| `PROXMOX_PVE_EXPORTER_CONTAINER_NAME` | Non | Le nom du conteneur de l'exporteur fourni. Par défaut `oneuptime-pve-exporter`, et pour un deuxième agent un nom à côté de celui de son collecteur, par exemple `oneuptime-pve-exporter-cluster2`. |
| `PROXMOX_AI_AGENT_CONTAINER_NAME` | Non | Le nom du conteneur de l'agent IA. Par défaut `oneuptime-proxmox-ai-agent`, et pour un deuxième agent un nom à côté de celui de son collecteur, par exemple `oneuptime-proxmox-ai-agent-cluster2`. |

## Ce que collecte l'agent

Le collecteur collecte l'exporteur toutes les 30 secondes : ses collectors de cluster une fois, sur `PVE_HOST` (ou sur le nœud où il lit le cluster tant que `PVE_HOST` est tombé), et ses collectors de nœud une fois pour chaque nœud de `PVE_NODES`. N'importe quel nœud répond aux collectors de cluster, dont `backup-info`, activé par défaut, pour tout le cluster. Les collectors de nœud (`config`, pour le démarrage au boot, et `replication`) ne lisent que le nœud que l'exporteur interroge : un nœud absent de `PVE_NODES` n'envoie donc ni les indicateurs de démarrage au boot de ses invités, dont **Guest Down** a besoin, ni ses tâches de réplication. Chaque série porte une étiquette `id` qui nomme la ressource : `node/<name>`, `qemu/<vmid>`, `lxc/<vmid>` ou `storage/<node>/<storage>`.

| Catégorie | Métriques |
| --- | --- |
| Disponibilité | `pve_up`, `pve_uptime_seconds` |
| Nœud | `pve_node_info`, `pve_cpu_usage_ratio`, `pve_cpu_usage_limit`, `pve_memory_usage_bytes`, `pve_memory_size_bytes` |
| Invité (VM ou LXC) | `pve_guest_info`, et des séries de CPU, de mémoire et de réseau sur les ID `qemu/*` et `lxc/*` (`pve_network_receive_bytes`, `pve_network_transmit_bytes`) |
| Stockage | `pve_disk_usage_bytes`, `pve_disk_size_bytes`, `pve_storage_info` |
| HA | `pve_ha_state` |
| Couverture des sauvegardes | `pve_not_backed_up_total` (les invités qu'aucune tâche de sauvegarde ne couvre ; une seule série au niveau du cluster, `id` `cluster/<name>`) et `pve_not_backed_up_info` (une série par invité non couvert, avec son `id`). Couvert signifie qu'au moins une tâche sélectionne l'invité : l'exporteur n'indique pas si les sauvegardes ont été exécutées récemment ni si elles ont réussi. |
| Démarrage au boot | `pve_onboot_status`, une série par invité : 1 quand l'invité est configuré pour démarrer au boot. **Guest Down** n'alerte que pour ces invités. |
| Réplication | `pve_replication_failed_syncs`, `pve_replication_duration_seconds`, `pve_replication_last_sync_timestamp_seconds`, `pve_replication_last_try_timestamp_seconds`, `pve_replication_next_sync_timestamp_seconds`, `pve_replication_info`, par tâche de réplication de stockage. Leur étiquette `id` est l'ID de la tâche (comme `100-0`), et non une ressource. |

Les critères des moniteurs et les filtres d'attributs comparent par égalité, et non par préfixe : le processeur `transform/pve-identity` du collecteur découpe donc aussi `id` en trois attributs. Les modèles d'alerte Proxmox intégrés filtrent dessus : gardez donc ce processeur si vous personnalisez la configuration :

| Attribut | Valeurs | Pour `qemu/100` |
| --- | --- | --- |
| `pve.scope` | `node`, `guest`, `storage`, `cluster` (`qemu` et `lxc` valent tous deux `guest`) | `guest` |
| `pve.type` | `node`, `qemu`, `lxc`, `storage` | `qemu` |
| `pve.id` | Tout ce qui suit le premier `/` de `id` (`pve1`, `100`, `pve1/local`) | `100` |

L'étiquette `id` d'origine est conservée telle quelle.

## Quand un nœud tombe

L'agent lit tout le cluster par l'API d'un seul nœud : celle de `PVE_HOST`, tant qu'il répond. Toutes les 15 secondes, son conteneur `oneuptime-pve-api-failover` vérifie ce nœud et, quand son API cesse de répondre, le collecteur lit le cluster sur le nœud suivant de `PVE_NODES` qui répond, jusqu'à ce que `PVE_HOST` réponde de nouveau. Avec le jeton d'API dans `.env`, il écarte aussi un nœud qui répond mais qui est coupé de la partie du cluster qui a le quorum, et dont la vue signalerait tous les autres nœuds comme tombés. L'[agent IA](#agent-ia) fait de même pour chacun de ses appels. Ainsi, quand un nœud tombe en panne, **Node Offline** se déclenche pour lui et le reste du cluster continue de remonter ses données, sans IP virtuelle à mettre en place. `docker logs oneuptime-pve-api-failover` indique sur quel nœud le cluster est lu, et pourquoi.

Ce que cela ne peut pas couvrir, c'est la machine sur laquelle tourne l'agent : si elle tombe, tout le cluster se tait et **Cluster Stopped Reporting** se déclenche. Exécutez l'agent hors du cluster, ou dans une VM que Proxmox HA redémarre sur un autre nœud (`ha-manager add vm:<vmid>`, sur un stockage partagé), et exécutez un seul agent par cluster : chaque agent lit tout le cluster, donc un second agent signale chaque ressource deux fois.

## Envoyer les notifications de Proxmox VE

pve-exporter indique quels invités une tâche de sauvegarde inclut, mais pas comment une sauvegarde s'est passée. Proxmox VE le dit lui-même, dans ses notifications : le résultat de chaque tâche de sauvegarde, un nœud isolé, une réplication en échec, des mises à jour en attente. Sur Proxmox VE 8.3 et les versions ultérieures, deux commandes, exécutées en tant que root sur n'importe quel nœud, envoient chaque notification à OneUptime comme un journal du cluster, sans rien installer, en plus de l'agent ou du push natif. Le guide de configuration du cluster les affiche avec votre URL, votre clé et le nom de votre cluster déjà renseignés.

```bash
pvesh create /cluster/notifications/endpoints/webhook --name oneuptime \
  --method post --url 'https://oneuptime.com/otlp/v1/logs' \
  --header "name=Content-Type,value=$(printf %s 'application/json' | base64 -w0)" \
  --header "name=x-oneuptime-token,value=$(printf %s '{{ secrets.token }}' | base64 -w0)" \
  --secret "name=token,value=$(printf %s 'YOUR_TELEMETRY_INGESTION_KEY' | base64 -w0)" \
  --secret "name=cluster,value=$(printf %s 'pve-prod' | base64 -w0)" \
  --body eyJyZXNvdXJjZUxvZ3MiOiBbeyJyZXNvdXJjZSI6IHsiYXR0cmlidXRlcyI6IFt7ImtleSI6ICJwcm94bW94LmNsdXN0ZXIubmFtZSIsICJ2YWx1ZSI6IHsic3RyaW5nVmFsdWUiOiB7eyBqc29uIHNlY3JldHMuY2x1c3RlciB9fSB9IH17eyNpZiBmaWVsZHMuaG9zdG5hbWV9fSwgeyJrZXkiOiAicHJveG1veC5ub2RlLm5hbWUiLCAidmFsdWUiOiB7InN0cmluZ1ZhbHVlIjoge3sganNvbiBmaWVsZHMuaG9zdG5hbWUgfX0gfSB9e3svaWZ9fV19LCAic2NvcGVMb2dzIjogW3sic2NvcGUiOiB7Im5hbWUiOiAicHJveG1veC12ZS1ub3RpZmljYXRpb25zIn0sICJsb2dSZWNvcmRzIjogW3sidGltZVVuaXhOYW5vIjogInt7IHRpbWVzdGFtcCB9fTAwMDAwMDAwMCIsICJib2R5IjogeyJzdHJpbmdWYWx1ZSI6IHt7IGpzb24gbWVzc2FnZSB9fSB9LCAiYXR0cmlidXRlcyI6IFt7ImtleSI6ICJwdmUubm90aWZpY2F0aW9uLnR5cGUiLCAidmFsdWUiOiB7InN0cmluZ1ZhbHVlIjoge3sganNvbiBmaWVsZHMudHlwZSB9fSB9IH0sIHsia2V5IjogInB2ZS5ub3RpZmljYXRpb24uc2V2ZXJpdHkiLCAidmFsdWUiOiB7InN0cmluZ1ZhbHVlIjoge3sganNvbiBzZXZlcml0eSB9fSB9IH0sIHsia2V5IjogInB2ZS5ub3RpZmljYXRpb24udGl0bGUiLCAidmFsdWUiOiB7InN0cmluZ1ZhbHVlIjoge3sganNvbiB0aXRsZSB9fSB9IH17eyNpZiBmaWVsZHMuW2pvYi1pZF19fSwgeyJrZXkiOiAicHZlLm5vdGlmaWNhdGlvbi5qb2JfaWQiLCAidmFsdWUiOiB7InN0cmluZ1ZhbHVlIjoge3sganNvbiBmaWVsZHMuW2pvYi1pZF0gfX0gfSB9e3svaWZ9fV19XX1dfV19 \
  --comment 'Sends this cluster'\''s notifications to OneUptime'
pvesh create /cluster/notifications/matchers --name oneuptime --target oneuptime \
  --comment 'Every notification, to OneUptime'
```

La première commande ajoute une cible webhook nommée `oneuptime`, qui garde la clé et le nom du cluster dans ses secrets ; la seconde ajoute un matcher sans règles, que Proxmox VE lit comme toutes les notifications. Utilisez le nom du cluster tel que OneUptime l'affiche : le `PROXMOX_CLUSTER_NAME` de l'agent ou, avec le push natif, le nom propre du cluster Proxmox.

Chaque notification arrive avec ces attributs :

| Attribut | Valeur |
| --- | --- |
| `pve.notification.type` | `vzdump` (une tâche de sauvegarde), `replication`, `fencing`, `package-updates` ou `system-mail` |
| `pve.notification.severity` | `info`, `notice`, `warning`, `error` ou `unknown` |
| `pve.notification.title` | Le titre de la notification |
| `pve.notification.job_id` | L'identifiant de la tâche de sauvegarde, pour une tâche de sauvegarde |
| `proxmox.node.name` | Le nœud qui l'a envoyée |

À partir de la notification d'une tâche de sauvegarde, OneUptime enregistre la dernière sauvegarde de chaque invité : si elle a réussi, quand elle s'est terminée, sa taille et sa durée. La page d'un invité l'affiche, la liste **Invités** l'a dans sa colonne Sauvegarde, la **Vue d'ensemble** du cluster compte les résultats, et une sauvegarde en échec reste sous **Attention requise** jusqu'à ce qu'une sauvegarde ultérieure de cet invité réussisse. Les alertes **Backup Job Failed** et **Node Fenced** lisent les mêmes journaux.

Pour arrêter de les envoyer :

```bash
pvesh delete /cluster/notifications/matchers/oneuptime
pvesh delete /cluster/notifications/endpoints/webhook/oneuptime
```

## Optionnel — Envoyer les journaux des services Proxmox

Par défaut, l'agent n'envoie que des métriques : la page **Journaux** du cluster reste donc vide. Les services Proxmox VE journalisent dans le journal systemd sous huit unités : `pveproxy`, `pvedaemon`, `pve-firewall`, `pve-ha-crm`, `pve-ha-lrm`, `pvescheduler`, `pvestatd` et `qmeventd`. Le `otel-collector-config.yaml` fourni contient un receiver `journald` commenté pour exactement ces unités, relié à un pipeline `logs` commenté qui appose `proxmox.cluster.name`, afin que les journaux arrivent sur votre cluster.

:::steps
### Exécuter l'agent sur un nœud

Le journal est propre à chaque hôte : un agent distant ne peut donc pas le lire. C'est la seule configuration qui va à l'encontre de [Où exécuter l'agent](#où-exécuter-lagent) : pour garder l'agent de métriques hors du cluster, exécutez plutôt sur le nœud un second collecteur dédié aux journaux (copiez la configuration, puis supprimez le receiver `prometheus` et le pipeline `metrics`).

### Activer le receiver

Décommentez le receiver `journald` et le pipeline `logs` dans `otel-collector-config.yaml`, ainsi que les volumes du journal dans `docker-compose.yml`, pour que le conteneur puisse lire le journal de l'hôte :

```yaml
- /var/log/journal:/var/log/journal:ro
- /etc/machine-id:/etc/machine-id:ro
```

### Remplacer l'image du collecteur

L'image standard `otel/opentelemetry-collector-contrib` est construite `FROM scratch` : elle n'a pas de `journalctl`, que le receiver journald exécute, et s'exécute sous un utilisateur qui ne peut pas lire le journal. Construisez ce wrapper et pointez dessus l'`image:` de `docker-compose.yml` :

```dockerfile title="Dockerfile"
FROM otel/opentelemetry-collector-contrib:0.167.0 AS otelcol
FROM debian:stable-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends systemd \
    && rm -rf /var/lib/apt/lists/*
COPY --from=otelcol /otelcol-contrib /otelcol-contrib
ENTRYPOINT ["/otelcol-contrib"]
CMD ["--config", "/etc/otelcol-contrib/config.yaml"]
```

Le paquet `systemd` n'est là que pour `journalctl`, et cette image s'exécute en tant que root, qui peut lire le journal. Ou bien passez-vous de Docker pour les journaux et exécutez le `.deb` de la version `otelcol-contrib` sur le nœud lui-même, où `journalctl` est déjà présent.
:::

Chaque nœud n'envoie que son propre journal : pour les journaux des services de tous les nœuds, exécutez le collecteur dédié aux journaux sur chaque nœud.

### Solution de repli sans image personnalisée : filelog sur /var/log/syslog

Pour garder l'image standard, suivez plutôt syslog. Installez rsyslog sur le nœud (`apt install rsyslog` ; Debian 12 et Proxmox VE 8 et ultérieurs ne le fournissent plus), montez le répertoire `/var/log` dans le conteneur (`- /var/log:/var/log:ro` ; le répertoire, et non le fichier, pour que la rotation des journaux ne fige pas un fichier obsolète), et utilisez un receiver `filelog` à la place du receiver journald :

```yaml
receivers:
  filelog:
    include:
      - /var/log/syslog
    start_at: end
```

Vous perdez le filtre par unité (syslog contient tout, pas seulement les huit services), et l'utilisateur de l'image standard doit pouvoir lire le fichier. Reliez-le au même pipeline `logs` commenté (`receivers: [filelog]`).

## Alternative sans installation : push OpenTelemetry natif de Proxmox VE 9+

Proxmox VE 9.0 et les versions ultérieures fournissent un serveur de métriques OpenTelemetry qui pousse les métriques des nœuds, des invités et du stockage vers n'importe quel endpoint OTLP/HTTP, sans agent ni exporteur à installer. Dans l'interface web de Proxmox, allez dans *Datacenter → Metric Server → Add → OpenTelemetry* et renseignez :

| Champ | Valeur |
| --- | --- |
| Server | Votre hôte OneUptime, comme `oneuptime.com`, ou votre hôte auto-hébergé |
| Port | `443` |
| Protocol | `https` |
| Path | `/otlp/v1/metrics` |
| Headers | `{"x-oneuptime-token": "YOUR_TELEMETRY_INGESTION_TOKEN"}` |

Ajoutez-le une fois : chaque nœud du cluster pousse ses propres métriques. OneUptime reconnaît le push et le traduit en séries `pve_*` identiques à celles qu'envoie l'agent, si bien que :

- le cluster s'enregistre sous le nom de votre cluster Proxmox (un nœud autonome, sous son nom de nœud), et un `proxmox.cluster.name` que vous définissez sous *Resource Attributes* reste utilisé à la place ;
- les pages Nœuds, Invités et Stockage, les graphiques de la vue d'ensemble, le catalogue de métriques et les modèles d'alerte de CPU, de mémoire et de stockage fonctionnent comme avec l'agent ;
- les séries d'origine `proxmox_node_*`, `proxmox_vm_*` et `proxmox_storage_*` restent dans [Metrics Explorer](/docs/monitor/metrics-monitor) pour tout ce que Proxmox VE signale d'autre (charge moyenne, swap, pressure stall, trafic par carte réseau).

### Quand un nœud cesse de se signaler

Chaque nœud ne pousse que son propre état : un nœud qui tombe ne peut donc pas le signaler lui-même. Ce sont les nœuds encore en vie qui le signalent à sa place :

- Environ 2 minutes après son dernier signalement, le nœud apparaît **Hors ligne** sur la page Nœuds. **Dernière fois vu**, sur la page du nœud lui-même, conserve l'heure de son propre dernier signalement.
- Après environ 5 minutes, **Node Offline** se déclenche pour lui. **Cluster Quorum at Risk** le compte aussi comme hors ligne ; comme ce modèle a besoin d'une fenêtre complète de 5 minutes de signalements, il se déclenche environ 7–9 minutes après que le nœud s'est tu.
- À son signalement suivant, il est de nouveau **En ligne**, et son alerte se rétablit.

Hors ligne signifie ici que le nœud a cessé de se signaler, pas forcément qu'il est en panne. Un nœud en marche mais dont le `pvestatd` est bloqué ou tué, dont le système de fichiers du cluster (`pmxcfs`) est arrêté, ou dont le réseau vers OneUptime est coupé, est signalé de la même façon.

Ce que cela ne couvre pas :

- Un hôte autonome, ou un cluster entier qui se tait d'un coup : il ne reste personne pour le signaler, aucune alerte par nœud ne se déclenche donc. Le cluster passe plutôt à **Déconnecté**, comme lorsque l'agent s'arrête.
- Un nœud silencieux depuis plus de 7 jours n'est plus signalé : son alerte se résout et il disparaît de la page Nœuds. Un OneUptime auto-hébergé modifie ces 7 jours avec `PVE_SILENT_NODE_RETENTION_HOURS`.
- Un nœud que vous retirez du cluster ressemble à un nœud mort. Utilisez **Retirer le nœud** sur sa page : il disparaît et son alerte se résout. Sinon, il reste Hors ligne jusqu'à 7 jours.
- Les invités et le stockage du nœud : seul le nœud lui-même est conservé comme Hors ligne. Ses VM, ses conteneurs et son stockage disparaissent de leurs pages environ 15 minutes après son dernier signalement, et les invités que HA redémarre sur un autre nœud réapparaissent sous ce nœud.

Après une panne d'ingestion de OneUptime, un nœud qui vient de se taire n'est signalé qu'une fois qu'un des autres a de nouveau poussé pendant 2 minutes : la panne elle-même ne déclenche donc jamais d'alerte pour chaque nœud. Un nœud qui était déjà Hors ligne le reste pendant une courte panne et garde son alerte ; après une panne de plus de 5 minutes, il est de nouveau signalé une fois que les autres ont poussé pendant 2 minutes.

Dans [Metrics Explorer](/docs/monitor/metrics-monitor), ces signalements sont les points `pve_up` = 0 portant l'étiquette `oneuptime.proxmox.inferred` = `not-reporting` : vous pouvez donc toujours les distinguer de ce qu'un nœud a dit de lui-même.

### Ce que le push natif ne permet pas

Le push natif n'envoie que ce que chaque nœud sait de lui-même : une partie de ce que collecte l'agent n'a donc pas d'équivalent natif :

| Nécessite l'agent | Pourquoi |
| --- | --- |
| État HA | Non poussé : le modèle **HA Resource in Error State** nécessite l'agent. |
| Indicateur de démarrage au boot | Non poussé : **Guest Down**, qui n'alerte que pour les invités configurés pour démarrer au boot, nécessite l'agent. |
| Couverture des sauvegardes et réplication | Non poussées : **Guest Not Backed Up**, **Backup Running Too Long** et **Replication Failing** nécessitent l'agent. |

Si vous en avez besoin, exécutez plutôt l'agent et supprimez le serveur de métriques : exécuter les deux signale chaque ressource deux fois.

Les résultats des sauvegardes, les nœuds isolés et les réplications en échec parviennent tout de même à OneUptime : [envoyez les notifications de Proxmox VE](#envoyer-les-notifications-de-proxmox-ve), qui fonctionnent aussi avec le push natif.

## Surveiller plusieurs clusters

Un agent lit un cluster. Pour en surveiller plusieurs depuis la même machine, installez chacun dans son propre dossier, avec son propre `.env` et ses propres noms de conteneur, car deux conteneurs ne peuvent pas partager un nom :

```bash
INSTALL_DIR=/opt/oneuptime-proxmox-agent-cluster2 bash install.sh
```

Le script nomme les conteneurs de l'agent d'après le dossier : `oneuptime-proxmox-agent-cluster2`, `oneuptime-pve-api-failover-cluster2`, `oneuptime-pve-exporter-cluster2` et `oneuptime-proxmox-ai-agent-cluster2`. Pour les choisir vous-même, définissez `PROXMOX_AGENT_CONTAINER_NAME`, ainsi que les autres du tableau ci-dessus, quand vous le lancez. Il enregistre les noms dans le `.env` de cet agent, de sorte qu'ils sont conservés quand vous relancez le script pour mettre à jour l'agent, et qu'un agent dont vous avez un jour modifié le `container_name` dans `docker-compose.yml` garde ce nom. Donnez à chaque dossier un nom qui lui est propre : Docker Compose nomme un projet d'après son seul dossier, si bien que le script refuse un dossier nommé comme un autre qui exécute déjà un agent ailleurs. Avec Docker Compose, définissez plutôt les noms dans le `.env` de chaque agent.

L'unité systemd suppose `/opt/oneuptime-proxmox-agent` : pour un autre dossier, enregistrez-la sous un autre nom, par exemple `oneuptime-proxmox-agent-cluster2.service`, et modifiez son `WorkingDirectory`. Passez le dossier au script de diagnostic avec `-d`.

## Exécuter comme service systemd

Pour démarrer l'agent avec la machine et le relancer en cas d'échec, installez son unité systemd. Elle suppose que l'agent se trouve dans `/opt/oneuptime-proxmox-agent`, là où le script d'installation le place :

```bash
sudo curl -fsSL https://oneuptime.com/install/proxmox-agent/systemd/oneuptime-proxmox-agent.service -o /etc/systemd/system/oneuptime-proxmox-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-proxmox-agent
```

## Mettre à jour l'agent

L'agent signale comme **Version de l'agent** la version du collecteur qu'épinglent ses fichiers. Lorsque celle-ci est plus ancienne que la version qu'épingle cette version de OneUptime, un signe d'avertissement apparaît à côté dans la **Vue d'ensemble** du cluster. Sélectionnez-le pour voir ces commandes. Un agent installé avant que ses fichiers ne signalent une version n'en affiche aucune tant qu'il n'a pas été mis à jour de cette façon.

L'image du collecteur est épinglée dans `docker-compose.yml` et sa configuration est un fichier situé à côté : tirer les images ne suffit donc pas à faire avancer l'agent. Relancez `install.sh` : il réutilise chaque valeur de votre `.env` existant (aucune question n'est reposée), actualise `docker-compose.yml` et `otel-collector-config.yaml` (un fichier que vous avez modifié est conservé sous `<file>.bak.<timestamp>`), tire les images et recrée l'agent pour que le collecteur lise sa nouvelle configuration. Un `.env` antérieur à `PVE_NODES` continue de ne lire que `PVE_HOST`, et le script indique les nœuds à y ajouter. Un agent installé hors de `/opt/oneuptime-proxmox-agent` a besoin de son dossier, `INSTALL_DIR=<folder> bash install.sh`, et conserve ses noms de conteneur.

```bash
curl -fsSL https://oneuptime.com/install/proxmox-agent -o install.sh
bash install.sh
```

Vous l'avez plutôt installé avec Docker Compose ? Dans le dossier de l'agent, téléchargez de nouveau les deux fichiers (et refaites toute modification que vous y aviez apportée), puis tirez les images et recréez l'agent :

```bash
curl -fsSLO https://oneuptime.com/install/proxmox-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/proxmox-agent/otel-collector-config.yaml
docker compose pull
docker compose up -d --force-recreate
```

## Désinstaller l'agent

```bash
cd /opt/oneuptime-proxmox-agent
docker compose down
```

Supprimez ensuite le jeton d'API sous *Datacenter → Permissions → API Tokens* si vous n'en avez plus besoin.

## Agent IA

Le `docker-compose.yml` de l'agent exécute aussi l'**Agent IA Proxmox**, `oneuptime-proxmox-ai-agent` (image `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`). Pendant que OneUptime AI enquête sur un incident ou une alerte sur ce cluster, elle exécute à travers lui des commandes `pvesh` en lecture seule — `pvesh get /cluster/status`, `pvesh get /nodes/pve1/qemu/101/status/current`, `pvesh get /nodes/pve1/tasks --errors 1 --limit 20` — et, uniquement si vous l'autorisez, applique des corrections comme le démarrage ou le redémarrage d'un invité. Il ne contient aucun binaire `pvesh` : chaque commande devient exactement un appel à l'API Proxmox VE sur `PVE_HOST`, avec un jeton du même `.env`. Il s'enregistre comme le cluster nommé `PROXMOX_CLUSTER_NAME`, comme le collecteur, et apparaît sur la page **Agent IA** du cluster dans OneUptime.

- **Les enquêtes IA sont activées par défaut.** Dès que l'agent se connecte, OneUptime AI enquête avec lui sur les incidents et les alertes de ce cluster, et la **Vue d'ensemble** du cluster affiche l'état de l'agent. Pour arrêter, définissez `ONEUPTIME_AI_INVESTIGATION=false` là où l'agent s'exécute (**Modifier**, sous **Ce que l'IA peut faire** sur la page de l'agent IA, montre comment), ou ne lancez pas l'agent.
- Le jeton d'API est la limite stricte. Les enquêtes utilisent le jeton PVEAuditor du collecteur (`PVE_API_TOKEN_ID` / `PVE_API_TOKEN_SECRET`), qui peut lire et rien d'autre ; si vous utilisez votre propre exporteur et n'avez aucun jeton dans `.env`, ajoutez-en un. Les corrections nécessitent un jeton propre à l'agent IA qui peut démarrer et arrêter les invités (`VM.PowerMgmt`, par exemple le rôle `PVEVMUser` sur `/vms` ou sur un pool), défini comme `ONEUPTIME_AI_PVE_API_TOKEN_ID` / `ONEUPTIME_AI_PVE_API_TOKEN_SECRET`.
- Il est en lecture seule, sauf si vous définissez `ONEUPTIME_AI_ALLOW_WRITES=true` ; `ONEUPTIME_AI_WRITE_TARGETS` (des VMID comme `100,101`, et `<node>/<service>` pour les services de nœud) limite ce qu'une correction peut toucher. Si l'agent s'exécute dans un invité de ce cluster, mettez le VMID de cet invité dans `ONEUPTIME_AI_PROTECTED_TARGETS`. `ONEUPTIME_AI_FIXES`, dans le même `.env`, indique comment les corrections s'exécutent — `ask-for-approval` (une personne approuve chacune), `automatic` ou `bypass-approval` — et la page de l'agent IA l'affiche en lecture seule ([Ce que l'IA peut faire, défini par l'agent](/docs/ai/infrastructure-ai-agents#ce-que-lia-peut-faire-défini-par-lagent)).
- Comme l'exporteur, il ne vérifie pas le certificat auto-signé de l'API, sauf si vous définissez `PVE_VERIFY_SSL=true` ou pointez `PVE_CA_FILE` vers la CA du cluster (`/etc/pve/pve-root-ca.pem`, montée dans le conteneur).
- Il s'exécute sous l'UID 1000, sans capabilities et avec un système de fichiers racine en lecture seule, et ne lit jamais `/access`, n'ouvre jamais de console et ne modifie jamais la configuration. Supprimez le service `oneuptime-proxmox-ai-agent` de `docker-compose.yml` si vous n'utilisez pas OneUptime AI.

Ce qu'il peut exécuter, comment fonctionnent les corrections et comment le dépanner : [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#clusters-proxmox). Le README de l'agent donne les commandes `pveum` exactes pour un jeton de corrections.

## Dépannage

:::details Exécutez d'abord le script de diagnostic
L'agent est livré avec un script, [`troubleshoot.sh`](https://oneuptime.com/install/proxmox-agent/troubleshoot.sh), qui vérifie toute la chaîne : le runtime de conteneurs, la collecte de l'exporteur, le nom du cluster apposé sur chaque métrique, la forme du jeton, les métriques propres au collecteur, et si OneUptime accepte la clé d'ingestion. Cette dernière vérification est la plus importante. OneUptime refuse une clé erronée avec `401` (`422` pour une clé désactivée ou une clé de navigateur), et le collecteur traite les deux comme définitifs : il supprime le lot et journalise une seule erreur `Exporting failed`, facile à manquer alors que le conteneur reste en bonne santé. Le script interroge `GET <url>/otlp/v1/validate` depuis le réseau de l'agent pour obtenir directement `200` (valide) ou `401` (invalide), et se rabat sur `POST /fluentd/v1/logs` avec les serveurs plus anciens.

```bash
curl -fsSL https://oneuptime.com/install/proxmox-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-proxmox-agent
```

Il se termine par un verdict qui nomme la cause la plus probable.
:::

:::details Aucun cluster n'apparaît dans OneUptime
1. Lisez les journaux du collecteur : `docker logs oneuptime-proxmox-agent`. Un `401` à l'export signifie une clé d'ingestion erronée ; une connexion refusée signifie une `ONEUPTIME_URL` erronée.
2. Vérifiez que l'exporteur répond. L'exporteur fourni ne publie pas son port sur l'hôte : interrogez-le donc depuis son réseau : `docker run --rm --network container:oneuptime-pve-exporter curlimages/curl -s "http://localhost:9221/pve?target=YOUR_PVE_HOST" | head` doit afficher des lignes `pve_*`. Pour votre propre exporteur, interrogez directement son `host:9221`.
3. Vérifiez que `PROXMOX_CLUSTER_NAME` est défini : le cluster est trouvé grâce à son attribut de ressource `proxmox.cluster.name`.
:::

:::details L'exporteur renvoie des erreurs 401 ou 595
Le jeton d'API est erroné ou n'a pas les permissions nécessaires. Vérifiez le format de l'ID du jeton (`user@realm!tokenname`), le secret, et que le rôle **PVEAuditor** est sur le chemin `/` pour le jeton et pour son utilisateur. Les journaux de l'exporteur lui-même montrent la réponse de l'API : `docker logs oneuptime-pve-exporter`.
:::

:::details Le cluster affiche « Lecture de l'API impossible »
L'agent fonctionne, mais il n'a pas lu le cluster depuis l'API de Proxmox VE depuis au moins 15 minutes, donc le cluster affiche **Lecture de l'API impossible** au lieu de **Connecté** : le nœud qu'il lit est en panne et aucun autre nœud de `PVE_NODES` ne répond, le jeton d'API a été révoqué ou a perdu le rôle **PVEAuditor**, ou la machine de l'agent ne joint le port `8006` d'aucun nœud. Ses pages gardent ce qu'il a lu en dernier. Le script de diagnostic ci-dessus vérifie chacun de ces points, et `docker logs oneuptime-pve-api-failover` indique quel nœud l'agent lit et pourquoi il a écarté les autres.
:::

:::details Uniquement des métriques de nœud, aucune métrique d'invité
Les séries d'invités (ID `qemu/*` et `lxc/*`) proviennent du collector de cluster de l'exporteur, que la configuration fournie active avec le paramètre de collecte `cluster=1`. Si vous avez personnalisé `otel-collector-config.yaml`, remettez le paramètre `cluster: ["1"]`.
:::

:::details Guest Down ou Replication Failing ne se déclenche jamais pour certains invités
Leurs indicateurs de démarrage au boot et leurs tâches de réplication viennent du nœud sur lequel ils tournent, et l'agent ne lit que les nœuds de `PVE_NODES`. Listez-y l'adresse propre de chaque nœud, comme `PVE_NODES=[192.168.1.10,192.168.1.11,192.168.1.12]`, et exécutez `docker compose up -d`. Si le collecteur ne démarre plus après votre modification, la liste a perdu ses crochets. Le script de diagnostic vérifie chaque nœud de la liste.
:::

:::details Les métriques arrivent dans le mauvais cluster
OneUptime enregistre un cluster Proxmox par son `proxmox.cluster.name`, que l'agent tire de `PROXMOX_CLUSTER_NAME`. Le modifier après les premières données crée un second cluster au lieu de renommer le premier.
:::

:::details Avec le push natif, un nœud apparaît Hors ligne
Il a cessé de se signaler : un nœud en panne, un `pvestatd` bloqué, un `pmxcfs` arrêté ou un réseau coupé vers OneUptime se ressemblent. Son prochain signalement le fait revenir. Si vous avez retiré le nœud du cluster, utilisez **Retirer le nœud** sur sa page ; sinon, il reste Hors ligne jusqu'à 7 jours. Voir [Quand un nœud cesse de se signaler](#quand-un-nœud-cesse-de-se-signaler).
:::

:::details Avec le push natif, les alertes Guest Down, HA ou de sauvegarde ne se déclenchent jamais
Le push natif n'envoie ni l'état HA, ni le démarrage au boot, ni la couverture des sauvegardes, ni la réplication. [Installez l'agent](#installer-lagent) pour les obtenir, et supprimez le serveur de métriques : exécuter les deux signale chaque ressource deux fois.
:::

:::details Les résultats des sauvegardes n'apparaissent jamais
1. Vérifiez la version de Proxmox VE : les cibles webhook nécessitent la 8.3 ou ultérieure (`pveversion`).
2. Vérifiez que la cible et son matcher existent : `pvesh get /cluster/notifications/endpoints/webhook` et `pvesh get /cluster/notifications/matchers` listent tous deux `oneuptime`.
3. Envoyez une notification de test avec `pvesh create /cluster/notifications/targets/oneuptime/test`. Elle apparaît sur la page **Journaux** du cluster en moins d'une minute ; sinon, la clé ou l'URL de la cible est erronée.
4. Vérifiez le nom du cluster dans les secrets de la cible : un nom que OneUptime ne connaît pas enregistre un second cluster.
:::

## Étapes suivantes

:::cards
- [Surveillance Proxmox](/docs/monitor/proxmox-monitor): Alerter sur les nœuds, les invités, le stockage, la HA, les sauvegardes et la réplication.
- [Agent Ceph](/docs/telemetry/ceph): Surveiller le stockage Ceph sous votre cluster Proxmox.
- [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents): Ce que l'agent IA Proxmox peut exécuter, et comment fonctionnent les corrections.
- [Collecteur OpenTelemetry sur l'hôte](/docs/telemetry/host-otel-collector): La vue au niveau système de chaque nœud.
:::
