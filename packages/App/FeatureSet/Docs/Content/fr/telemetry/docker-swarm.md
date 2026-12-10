# Agent Docker Swarm

L'agent Docker Swarm de OneUptime surveille un cluster Docker Swarm : ses nœuds, services, tâches, stacks, réseaux overlay, secrets, configs et volumes, ainsi que les métriques et les journaux de chaque conteneur. Vous l'exécutez avec Docker Compose sur un nœud manager du swarm, et le cluster apparaît dans OneUptime avec tout cela. Les [moniteurs Docker Swarm](/docs/monitor/docker-swarm-monitor) alertent sur ce qui arrive.

:::cards
- [Installer l'agent](#installer-lagent): Le script d'installation ou Docker Compose, sur un nœud manager.
- [Ce que l'agent collecte](#ce-que-collecte-lagent): L'inventaire, les compteurs du cluster, et les métriques et journaux des conteneurs.
- [Agent IA](#agent-ia): Laisser OneUptime AI lire le swarm pendant qu'elle enquête.
- [Dépannage](#dépannage): Un script de diagnostic, et les problèmes habituels.
:::

## Fonctionnement

L'agent se compose de trois conteneurs, tous définis dans un seul `docker-compose.yml` :

1. **Collecteur** : un OpenTelemetry Collector qui lit `docker_stats` pour les métriques de chaque conteneur, suit les fichiers journaux des conteneurs et suit le fichier d'instantané de l'inventaire. Il appose le nom de votre cluster sur tout (`docker.swarm.cluster.name`), et le service et le nœud de chaque tâche sur ses métriques, puis envoie le tout à OneUptime via OTLP.
2. **Poller d'inventaire** : un petit sidecar `curl` et `jq` qui, toutes les 5 minutes, parcourt l'API du manager du swarm (`/nodes`, `/services`, `/tasks`, `/networks`, `/secrets`, `/configs`, `/volumes`) et déduit les stacks du label de service `com.docker.stack.namespace`. Il écrit une ligne JSON par objet, que le collecteur transmet. Chaque minute, il lit aussi si chaque nœud est prêt et combien de réplicas chaque service veut et exécute, et les écrit sous forme de métriques (à partir de la version 0.161.3 des fichiers de l'agent).
3. **Agent IA** : `oneuptime-docker-swarm-ai-agent`, qui exécute les commandes `docker` que demande OneUptime AI pendant qu'elle enquête sur un incident ou une alerte sur ce cluster. Il est en lecture seule, sauf si vous autorisez les corrections (voir [Agent IA](#agent-ia)).

```mermaid title="Trois conteneurs sur un nœud manager"
flowchart TB
    api["API Docker Engine<br/>sur le manager"]
    files["Statistiques et fichiers<br/>journaux des conteneurs"]
    poller["Poller d'inventaire"] -->|"toutes les 5 minutes"| api
    poller -->|"Lignes JSON sur<br/>un volume partagé"| collector["Collecteur"]
    files --> collector
    collector -->|"OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"enquête sur un incident<br/>ou une alerte"| ai["Agent IA Docker Swarm"]
    ai -->|"commandes docker"| api
```

Le cluster s'enregistre avec ses premières données, sous le nom de cluster que vous configurez.

## Avant de commencer

- Un nœud **manager** du swarm sur lequel exécuter l'agent : le poller d'inventaire et l'agent IA appellent des endpoints d'API auxquels seuls les managers répondent.
- Docker Engine 20.10 ou ultérieur avec le plugin Docker Compose v2.
- Une clé d'ingestion. Créez-en une sous **Paramètres du projet → Télémétrie & APM → Clés d'ingestion** et copiez sa valeur.
- Du HTTPS sortant du nœud vers votre URL OneUptime.

### Où exécuter l'agent

Exécutez-le sur un nœud manager. Le collecteur rapporte les conteneurs du nœud sur lequel il tourne : pour les métriques des conteneurs de tous les nœuds, exécutez donc le collecteur sur chaque nœud, tous avec le même `DOCKER_SWARM_CLUSTER_NAME` ; le poller d'inventaire et l'agent IA n'ont besoin de tourner que sur un seul manager. `install.sh` laisse l'agent IA de côté sur un nœud qui n'est pas un manager (et retire celui qu'il y avait installé auparavant). Un agent IA démarré malgré tout sur un worker ne s'enregistre jamais pour le cluster : il attend que son nœud devienne un manager, et ne peut donc pas évincer l'agent IA du manager. Vous déployez l'agent comme stack swarm plutôt qu'avec Compose ? Gardez le poller d'inventaire et l'agent IA sur des managers avec la contrainte `node.role == manager`.

## Installer l'agent

:::steps
### Installer et démarrer l'agent

Chaque instance de OneUptime sert le script d'installation et les fichiers de l'agent de sa propre version : les commandes ci-dessous les téléchargent depuis `https://oneuptime.com`, donc sur une instance auto-hébergée, remplacez cette adresse par votre URL. Le script d'installation est d'abord enregistré sous `install.sh`, pour que vous puissiez le lire avant de l'exécuter.

:::tabs
@tab install.sh
Téléchargez le script d'installation et exécutez-le sur un nœud manager :

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent -o install.sh
sh install.sh
```

Le script demande votre URL OneUptime, la clé d'ingestion et un nom pour le cluster. Il s'installe dans `/opt/oneuptime-docker-swarm-agent`, écrit un fichier `.env` que seul son propriétaire peut lire, avec le nom d'hôte du nœud comme `DOCKER_SWARM_NODE_NAME`, et démarre les trois conteneurs. Ajoutez `--no-ai-agent` pour laisser l'agent IA de côté.
@tab Docker Compose
Téléchargez `docker-compose.yml`, `otel-collector-config.yaml` et `inventory-snapshot.sh` depuis votre OneUptime dans un nouveau dossier sur un nœud manager :

```bash
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/otel-collector-config.yaml
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/inventory-snapshot.sh
chmod +x inventory-snapshot.sh
```

Créez un fichier `.env` à côté. Il contient la clé d'ingestion : gardez-le privé avec `chmod 600 .env` :

```bash title=".env"
ONEUPTIME_URL=https://oneuptime.com
ONEUPTIME_INGESTION_KEY=your-telemetry-ingestion-key
DOCKER_SWARM_CLUSTER_NAME=my-swarm
```

Ajoutez-y le nom du nœud. Le collecteur l'appose sur les métriques des conteneurs du nœud :

```bash
echo "DOCKER_SWARM_NODE_NAME=$(docker info --format '{{.Name}}')" >> .env
```

Démarrez l'agent :

```bash
docker compose up -d
```
:::

### Vérifier que l'agent s'exécute

```bash
docker compose ps
docker compose logs --tail 50 oneuptime-docker-swarm-agent oneuptime-docker-swarm-inventory
```

`docker compose ps` liste trois conteneurs : le collecteur (`oneuptime-docker-swarm-agent`), le poller d'inventaire (`oneuptime-docker-swarm-inventory`) et l'agent IA (`oneuptime-docker-swarm-ai-agent`).

### Trouver le cluster dans OneUptime

Ouvrez **Produits → Infrastructure → Docker Swarm → Tous les clusters**. Le cluster apparaît en quelques minutes, et ses pages **Nœuds**, **Services**, **Tâches**, **Stacks**, **Réseaux**, **Secrets**, **Configurations** et **Volumes** se remplissent après le premier instantané de l'inventaire, en moins de 5 minutes. La page **Topologie** du cluster dessine ses stacks, services, tâches et nœuds sur une seule carte : voir [Topologie](/docs/telemetry/topology#ouvrir-la-carte-propre-à-une-ressource).
:::

## Variables d'environnement

Le script d'installation écrit les quatre premières dans `/opt/oneuptime-docker-swarm-agent/.env` ; une installation Docker Compose les lit dans le `.env` situé à côté de `docker-compose.yml`. Ajoutez-y ou modifiez-y n'importe laquelle, puis exécutez `docker compose up -d` dans ce dossier.

| Variable | Obligatoire | Description |
| --- | --- | --- |
| `ONEUPTIME_URL` | Oui | Votre URL OneUptime, comme `https://oneuptime.com` ou votre instance auto-hébergée. Utilisez `http://` et son port si l'instance ne parle que HTTP. |
| `ONEUPTIME_INGESTION_KEY` | Oui | La clé d'ingestion de **Paramètres du projet → Télémétrie & APM → Clés d'ingestion**. |
| `DOCKER_SWARM_CLUSTER_NAME` | Non | Le nom du cluster dans OneUptime, et la clé par laquelle les données de chaque nœud se rejoignent : apposé sur tout comme attribut de ressource `docker.swarm.cluster.name`. Gardez-le stable : le modifier plus tard enregistre un second cluster. Par défaut `docker-swarm`. |
| `DOCKER_SWARM_NODE_NAME` | Non | Le nom du nœud, apposé sur les métriques et les journaux de ses conteneurs comme attribut de ressource `docker.swarm.node.name`, par lequel filtre un [moniteur Docker Swarm](/docs/monitor/docker-swarm-monitor#paramètres-du-moniteur). Le script d'installation le définit sur le nom d'hôte du nœud, tel que l'affiche `docker node ls`. Vide : aucun nom de nœud n'est apposé. |
| `DOCKER_INVENTORY_INTERVAL_SECONDS` | Non | La fréquence à laquelle le poller d'inventaire prend un instantané, en secondes. Par défaut `300`. |
| `DOCKER_API_VERSION` | Non | La version de l'API Docker Engine que parlent le collecteur et le poller d'inventaire. Vide par défaut : ils utilisent celle du démon, si bien que tout Docker Engine à partir de 20.10 fonctionne. Ne la définissez que pour épingler une version (voir [Dépannage](#dépannage)). L'agent IA la négocie, sauf si vous en définissez une. |
| `ONEUPTIME_LOG_OPERATOR_1` à `ONEUPTIME_LOG_OPERATOR_5` | Non | Vos propres operators de collecteur, chacun en JSON, pour un format de journal que l'agent ne lit pas. Voir [Lire votre propre format de journal](#lire-votre-propre-format-de-journal). |

Les réglages propres à l'agent IA se trouvent sous [Agent IA](#agent-ia).

## Ce que collecte l'agent

| Signal | Source | Où il apparaît |
| --- | --- | --- |
| Les nœuds, services, tâches, stacks, réseaux, secrets, configs et volumes | Le poller d'inventaire, depuis l'API du manager du swarm | Les listes et pages de détail du cluster |
| Compteurs du cluster (nœuds prêts, tâches en cours, services, stacks, …) | Le même instantané | Les pastilles de comptage de la vue d'ensemble et les badges du menu latéral |
| L'état prêt de chaque nœud et les réplicas de chaque service, chaque minute | Le poller d'inventaire, sous forme des métriques `docker.swarm.node.ready`, `docker.swarm.service.replicas.desired` et `docker.swarm.service.replicas.running` | Les alertes Node Not Ready et Service Replicas Mismatch, et la page **Métriques** |
| CPU, mémoire, nombre de processus et durée de fonctionnement des conteneurs | Le récepteur `docker_stats` | La page **Métriques** |
| Journaux stdout et stderr des conteneurs | Le récepteur `filelog` | La page **Journaux** |

Les métriques de chaque tâche portent l'identité de son conteneur, qu'ajoute le récepteur `docker_stats` (`container.name`, `container.image.name`, `container.id` et `container.runtime=docker`), son service et l'ID de son nœud, que le collecteur copie depuis les labels que Swarm pose sur la tâche (`docker.swarm.service.name` et `docker.swarm.node.id`), et le nom de son nœud, tiré de `DOCKER_SWARM_NODE_NAME` (`docker.swarm.node.name`). Les [moniteurs Docker Swarm](/docs/monitor/docker-swarm-monitor#paramètres-du-moniteur) filtrent par ces attributs.

### En quoi il diffère de l'agent Docker

L'[agent Docker](/docs/telemetry/docker-host) modélise un seul hôte, et appose `host.name` sur tout. L'agent Docker Swarm appose `docker.swarm.cluster.name` et jamais `host.name`, à dessein : OneUptime range alors les données sous le cluster swarm, au lieu d'enregistrer chaque nœud comme un hôte à part entière.

## Ce que montrent les pages du cluster

Les pages du cluster lisent le même inventaire et le jugent selon les règles de Docker lui-même, comme le font `docker node ls` et `docker service ls`, si bien que la vue d'ensemble, les listes et la page propre d'un nœud, d'un service ou d'une tâche sont toujours d'accord :

- **Vue d'ensemble** : la santé du swarm, et **Attention requise** : ce qui est cassé ou mérite un coup d'œil, le plus urgent d'abord, chacun avec la raison et l'erreur de Docker lui-même. Un nœud arrêté, un manager que les autres ne joignent pas, un swarm sur le point de perdre la majorité de ses managers, un service dont aucun réplica ne tourne ou à qui il en manque, une mise à jour progressive en pause ou annulée, des tâches qui échouent sans cesse. En dessous, chaque nœud en un coup d'œil.
- **Nœuds**, **Services** et **Tâches** : l'état de chaque ligne avec les mêmes mots et les mêmes couleurs, avec la raison.
- La page propre d'un nœud, d'un service ou d'une tâche : ce qui y mérite un coup d'œil, ses tâches, ce qui est ouvert à son sujet, les alertes qui le surveillent avec une étape pour les activer, et ce que Docker en rapporte.

## Étiqueter le cluster avec des étiquettes de projet

Un attribut de ressource qui commence par `oneuptime.label.` devient une étiquette de projet sur le cluster : `oneuptime.label.<dimension>=<value>` correspond à l'étiquette `<dimension>:<value>`. Ajoutez les attributs au processeur `resource` dans `otel-collector-config.yaml`, à côté de `docker.swarm.cluster.name` :

```yaml
processors:
  resource:
    attributes:
      # ...existing attributes...
      - key: oneuptime.label.team
        value: platform
        action: upsert
      - key: oneuptime.label.env
        value: production
        action: upsert
```

Le collecteur ne lit sa configuration qu'au démarrage : exécutez `docker compose restart oneuptime-docker-swarm-agent`. Le cluster affiche alors les étiquettes `team:platform` et `env:production`. Les étiquettes sont comparées sans tenir compte de la casse : une étiquette `Production` existante est donc réutilisée plutôt que dupliquée, et l'agent ne retire jamais une étiquette que quelqu'un a ajoutée dans OneUptime.

## Lire votre propre format de journal

L'agent lit les niveaux des formats qu'écrivent la plupart des programmes. Pour un format qu'il ne lit pas, comme un format maison, donnez-lui jusqu'à cinq operators de collecteur personnalisés, chacun en JSON dans `ONEUPTIME_LOG_OPERATOR_1` à `ONEUPTIME_LOG_OPERATOR_5`. Ils s'exécutent sur chaque ligne de journal de conteneur après que l'agent a lu son conteneur et son flux, et avant qu'il lise le niveau de la ligne. Pour définir le niveau d'une ligne, écrivez-le dans `attributes.severity_text` sous la forme d'un mot que l'agent lit, comme `ERROR`, `warn` ou `critical`, et passez la ligne à `severity-router`, la première étape de l'agent. Un operator qui définit lui-même la gravité, comme un `severity_parser`, voit son résultat écrasé : l'agent lit le niveau de chaque ligne après vos operators.

Pour des lignes comme `<<E>> payment failed`, dont la lettre est le niveau, exécutez le script d'installation avec l'operator défini :

```bash
export ONEUPTIME_LOG_OPERATOR_1='{"type":"regex_parser","id":"inhouse-level","if":"body matches \"^<<[DIWEF]>> \"","regex":"^<<(?P<severity_text>[DIWEF])>> "}'
sh install.sh
```

Le script écrit chaque operator dans `.env` entre guillemets simples, et les vérifie avec le propre `validate` du collecteur avant de remplacer votre `.env`. Si le collecteur les refuse, le script s'arrête avec le message du collecteur, et l'agent continue de tourner avec ce qu'il avait. Un operator présent dans `.env` y reste quand vous relancez le script sans lui ; un operator contenant un guillemet simple est refusé, car `.env` ne peut pas le conserver.

Avec Docker Compose, placez-les dans le `.env` à côté de `docker-compose.yml`, chaque valeur entre guillemets simples, et exécutez `docker compose up -d`. Le service `oneuptime-docker-swarm-agent-config-check` effectue d'abord la même vérification, et l'agent ne démarre que si elle réussit.

[Agent Kubernetes](/docs/telemetry/kubernetes-agent#lire-votre-propre-format-de-journal) explique les operators de l'exemple, que l'agent Kubernetes accepte aussi.

## Exécuter comme service systemd

Pour démarrer l'agent avec le nœud et le relancer en cas d'échec, installez son unité systemd. Elle suppose que l'agent se trouve dans `/opt/oneuptime-docker-swarm-agent`, là où le script d'installation le place :

```bash
sudo curl -fsSL https://oneuptime.com/install/docker-swarm-agent/systemd/oneuptime-docker-swarm-agent.service -o /etc/systemd/system/oneuptime-docker-swarm-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-docker-swarm-agent
```

## Mettre à jour l'agent

L'agent rapporte la version de ses fichiers : la version du collecteur qu'ils exécutent, dont le dernier nombre augmente chaque fois que OneUptime modifie les fichiers et non le collecteur. Quand elle est plus ancienne que la version que livre cette version de OneUptime, un signe d'avertissement apparaît à côté de la version de l'agent, sur la page **Vue d'ensemble** du cluster. Sélectionnez-le pour voir ces commandes.

Relancez le script d'installation sur le nœud manager, et répondez à ses questions avec la même URL, la même clé et le même nom de cluster. Il télécharge les derniers fichiers, tire les images et redémarre l'agent :

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent -o install.sh
sh install.sh
```

Le script réécrit `.env` à partir de vos réponses. Il ne conserve que les listes de cibles de l'agent IA, ce que l'IA peut faire (`ONEUPTIME_AI_INVESTIGATION`, `ONEUPTIME_AI_FIXES`) et vos operators de journaux (`ONEUPTIME_LOG_OPERATOR_1` à `ONEUPTIME_LOG_OPERATOR_5`) : rajoutez toute variable que vous avez définie vous-même, comme `DOCKER_API_VERSION`. Vous aviez activé les corrections de l'IA ? Lancez-le en tant que `ONEUPTIME_AI_ALLOW_WRITES=true sh install.sh` pour les garder actives. Vous aviez laissé l'agent IA de côté ? Passez de nouveau `--no-ai-agent`.

Avec Docker Compose, téléchargez de nouveau les trois fichiers dans le dossier de l'agent (puis refaites toute modification apportée à `docker-compose.yml`), et tirez les images puis redémarrez :

```bash
docker compose pull
docker compose up -d --force-recreate
```

La version du collecteur est épinglée dans les fichiers : tirer les images ne suffit donc pas à faire avancer l'agent.

## Désinstaller l'agent

```bash
cd /opt/oneuptime-docker-swarm-agent
docker compose down
```

## Agent IA

Le `docker-compose.yml` du swarm (et `install.sh`) exécute aussi l'**Agent IA Docker Swarm** : un troisième conteneur, `oneuptime-docker-swarm-ai-agent` (image `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`), qui exécute les commandes `docker` en lecture seule que demande OneUptime AI pendant qu'elle enquête sur un incident ou une alerte sur ce cluster — `docker node ls`, `docker service ps web --no-trunc`, `docker service logs --tail 200 web` — et, uniquement si vous l'autorisez, applique des corrections comme le redémarrage progressif d'un service nommé. Il lit les mêmes `ONEUPTIME_URL`, `ONEUPTIME_INGESTION_KEY` et `DOCKER_SWARM_CLUSTER_NAME` que le collecteur, sert donc exactement ce cluster, et apparaît sur la page **IA → Agent IA** du cluster dans OneUptime.

- **Les enquêtes IA sont activées par défaut.** Dès que l'agent se connecte, OneUptime AI enquête avec lui sur les incidents et les alertes de ce cluster, et la **Vue d'ensemble** du cluster affiche l'état de l'agent. Pour arrêter, définissez `ONEUPTIME_AI_INVESTIGATION=false` là où l'agent s'exécute (**Modifier**, sous **Ce que l'IA peut faire** sur la page de l'agent IA, montre comment), ou ne lancez pas l'agent.
- Comme le poller d'inventaire, il **doit tourner sur un nœud manager** : les commandes sur les nœuds, services et tâches sont réservées aux managers. Sur un worker, il n'exécute rien et ne s'enregistre pas pour le cluster tant que le nœud n'est pas un manager (son `/status` indique pourquoi). Exécutez-en un par cluster.
- Il est en **lecture seule**, sauf si vous définissez `ONEUPTIME_AI_ALLOW_WRITES=true` dans `.env` et exécutez `docker compose up -d` (ou lancez `install.sh` avec ; l'installeur écrit `ONEUPTIME_AI_ALLOW_WRITES`, `ONEUPTIME_AI_INVESTIGATION`, `ONEUPTIME_AI_FIXES`, `ONEUPTIME_AI_WRITE_TARGETS` et `ONEUPTIME_AI_PROTECTED_TARGETS` de son environnement dans `.env`, et une relance conserve ce que `.env` contient déjà pour les quatre derniers, sauf si vous passez cette variable, même vide) ; `ONEUPTIME_AI_WRITE_TARGETS` (motifs glob de noms de services et de nœuds, par exemple `web_*,api_*`) limite ce qu'une correction peut toucher. `ONEUPTIME_AI_FIXES`, dans le même `.env`, indique comment les corrections s'exécutent — `ask-for-approval` (une personne approuve chacune), `automatic` ou `bypass-approval` — et la page de l'agent IA l'affiche en lecture seule ([Ce que l'IA peut faire, défini par l'agent](/docs/ai/infrastructure-ai-agents#ce-que-lia-peut-faire-défini-par-lagent)). Vider un nœud demande toujours l'approbation d'une personne, quel que soit le mode.
- Il s'exécute en root avec le socket Docker monté, car le socket appartient à root — et sur un manager, quiconque peut utiliser le socket contrôle tout le swarm, `:ro` ou non. La politique de commandes de l'agent est la limite : il ne crée ni ne supprime jamais de services ou de stacks, ne touche jamais aux secrets ni aux configs, et ne modifie jamais lui-même, le collecteur, le poller d'inventaire ni quoi que ce soit dans `ONEUPTIME_AI_PROTECTED_TARGETS` (motifs glob de noms de services et de nœuds).
- `install.sh --no-ai-agent` le laisse de côté, ou supprimez le service `oneuptime-docker-swarm-ai-agent` de `docker-compose.yml`.

Ce qu'il peut exécuter, comment fonctionnent les corrections et comment le dépanner : [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#clusters-docker-swarm).

## Dépannage

:::details Exécutez d'abord le script de diagnostic
L'agent est livré avec un script, [`troubleshoot.sh`](https://oneuptime.com/install/docker-swarm-agent/troubleshoot.sh), qui vérifie toute la chaîne : les conteneurs, que le poller d'inventaire est sur un manager (`docker node ls`), le fichier d'instantané, le nom du cluster apposé sur tout, la forme du jeton, les métriques propres au collecteur, et si OneUptime accepte la clé d'ingestion. Cette dernière vérification est la plus importante. OneUptime refuse une clé erronée avec `401` (`422` pour une clé désactivée ou une clé de navigateur), et le collecteur la journalise comme une ligne `Exporting failed` par lot, facile à manquer. Le script interroge `GET <url>/otlp/v1/validate` pour obtenir directement `200` (valide) ou `401` (invalide). Exécutez-le sur le nœud manager :

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-docker-swarm-agent
```
:::

:::details Le cluster n'apparaît jamais
Exécutez d'abord le script de diagnostic. Sinon, lisez les journaux du collecteur (`docker compose logs oneuptime-docker-swarm-agent`), vérifiez que `ONEUPTIME_INGESTION_KEY` et `ONEUPTIME_URL` dans `.env` sont corrects, et que le nœud joint votre URL OneUptime.
:::

:::details Aucun inventaire n'apparaît
Vérifiez que le poller d'inventaire tourne sur un manager : `docker node ls` doit y réussir. Cherchez ensuite des lignes `failed to emit ...` dans ses journaux : `docker compose logs oneuptime-docker-swarm-inventory`.
:::

:::details Le cluster bascule à l'état déconnecté
Un cluster passe à l'état déconnecté quand OneUptime n'a rien reçu de lui pendant 15 minutes ; OneUptime vérifie toutes les 5 minutes, et le temps pendant lequel il ne recevait lui-même pas de données ne compte pas. Assurez-vous que le conteneur du collecteur reste démarré : `docker compose ps` l'affiche.
:::

:::details Le collecteur s'arrête avec "client version is too new"
Les journaux du collecteur affichent :

```text
Error: cannot start pipelines: failed to start "docker_stats" receiver:
Error response from daemon: client version 1.44 is too new.
Maximum supported API version is 1.41
```

La version d'API la plus élevée du démon est inférieure à celle qu'a demandée le collecteur (Docker Engine 20.10 s'arrête à `1.41`) : le récepteur `docker_stats` ne peut donc pas démarrer et le conteneur redémarre en boucle. Le collecteur négocie la version avec le démon, sauf si `DOCKER_API_VERSION` en fixe une, et les fichiers de l'agent antérieurs à la version 0.161.2 épinglaient `1.44`. [Mettez à jour l'agent](#mettre-à-jour-lagent), et retirez de `.env` tout `DOCKER_API_VERSION` qui fixe une version (ou laissez-le vide, `DOCKER_API_VERSION=`), sur chaque nœud où tourne l'agent.

Pour épingler malgré tout une version, ne dépassez pas la version la plus élevée du démon :

```bash
docker version --format '{{ .Server.APIVersion }}'
```

Définissez `DOCKER_API_VERSION` sur cette valeur dans `.env`, puis exécutez `docker compose up -d` sur chaque nœud où tourne l'agent. Les démons plus récents servent toujours les anciennes versions d'API : le réglage continue donc de fonctionner après une mise à niveau de Docker.
:::

:::details Le cluster apparaît sous un mauvais nom
Le nom du cluster vient de `DOCKER_SWARM_CLUSTER_NAME`. Modifiez-le dans `.env` et exécutez `docker compose up -d` : un nouveau nom enregistre un nouveau cluster au lieu de renommer l'ancien.
:::

:::details Le CPU des tâches est une ligne plate
Un ancien `otel-collector-config.yaml` envoie le chiffre de CPU calculé par le récepteur `docker_stats` lui-même. Depuis le collecteur 0.150.0, le récepteur le calcule à partir d'une seule lecture des statistiques : tout le CPU qu'un conteneur a utilisé depuis son démarrage, divisé par tout le CPU que le nœud a utilisé depuis son amorçage. La ligne bouge à peine et ne suit pas la charge, contrairement à `container.cpu.usage.total`. Un tel agent rapporte la version 0.161.0 ou antérieure, donc un signe d'avertissement apparaît à côté de sa version : téléchargez de nouveau les fichiers de l'agent, comme le montre [Mettre à jour l'agent](#mettre-à-jour-lagent). À partir de sa deuxième lecture, le collecteur envoie alors le CPU que chaque conteneur a utilisé sur chaque intervalle de 30 secondes. Les lectures déjà enregistrées restent telles quelles.
:::

:::details L'inventaire ne change plus
Les fichiers de l'agent antérieurs à la version 0.161.3 commençaient chaque instantané par les mêmes octets, si bien que le collecteur prenait le nouvel instantané d'un swarm calme pour un instantané déjà lu : les listes du cluster ne changeaient plus et se vidaient 15 minutes après le démarrage de l'agent. [Mettez à jour l'agent](#mettre-à-jour-lagent) sur le manager où tourne le poller d'inventaire.
:::

## Étapes suivantes

:::cards
- [Surveillance Docker Swarm](/docs/monitor/docker-swarm-monitor): Alerter sur les nœuds, les services, les tâches et les conteneurs.
- [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents): Ce que l'agent IA Docker Swarm peut exécuter, et comment fonctionnent les corrections.
- [Agent Docker](/docs/telemetry/docker-host): Surveiller plutôt un seul hôte Docker.
:::
