# Agent VMware

L'agent VMware de OneUptime surveille VMware vSphere : vCenter Server, les hôtes ESXi, les machines virtuelles, les datastores, les clusters, les pools de ressources et vSAN. C'est un OpenTelemetry Collector standard dont le [récepteur `vcenter`](https://github.com/open-telemetry/opentelemetry-collector-contrib/tree/main/receiver/vcenterreceiver) lit l'API vSphere avec un utilisateur en lecture seule, appose le nom de votre vCenter sur chaque métrique et l'envoie à OneUptime : aucun plugin sur vCenter, et rien à l'intérieur des VM. Les [moniteurs VMware](/docs/monitor/vmware-monitor) alertent sur ce qui arrive.

:::cards
- [Installer l'agent](#installer-lagent): Un utilisateur en lecture seule, puis le script d'installation, Docker Compose ou systemd.
- [Ce que l'agent collecte](#ce-que-collecte-lagent): Chaque objet vSphere, son identité et ses métriques.
- [Agent IA](#agent-ia): Laisser OneUptime AI lire le vCenter pendant qu'elle enquête.
- [Dépannage](#dépannage): Un script de diagnostic, et les problèmes habituels.
:::

## Fonctionnement

Un agent surveille un endpoint vSphere : un **vCenter Server**, qui couvre chaque datacenter, cluster et hôte qu'il gère, ou un **hôte ESXi autonome** qu'aucun vCenter ne gère. Exécutez un agent par vCenter. Le collecteur parcourt tout l'inventaire une fois par collecte (toutes les 2 minutes par défaut) et envoie une ressource par objet. Le même fichier Compose exécute à côté l'agent IA VMware, pour OneUptime AI. Vous préférez vous passer de Docker ? Le même collecteur, avec la même configuration, s'exécute aussi comme service systemd sur n'importe quelle machine Linux.

```mermaid title="De vSphere à OneUptime"
flowchart TB
    vsphere["vCenter Server<br/>ou un hôte ESXi"]
    collector["Collecteur,<br/>récepteur vcenter"] -->|"lit l'inventaire<br/>toutes les 2 minutes"| vsphere
    collector -->|"OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"enquête sur un incident<br/>ou une alerte"| ai["Agent IA VMware"]
    ai -->|"commandes govc<br/>en lecture seule"| vsphere
```

Le vCenter s'enregistre avec ses premières données, sous le nom que l'agent appose sur chaque métrique en tant que `vmware.vcenter.name`. Pour surveiller un vCenter sans exécuter d'agent du tout, voir [VMware sans agent](/docs/telemetry/vmware-agentless) : l'une de vos sondes collecte les mêmes données avec un compte en lecture seule.

## Avant de commencer

- Docker Engine 20.10 ou ultérieur avec le plugin Docker Compose v2 ou, pour installer sans Docker, une machine Linux (x86_64 ou arm64) avec systemd 235 ou ultérieur. Dans les deux cas, la machine doit joindre vCenter en HTTPS (TCP 443).
- vCenter Server ou ESXi 7.0 ou ultérieur : le récepteur prend en charge vSphere 7 et 8.
- Un compte capable de créer un utilisateur vSphere et de lui attribuer un rôle sur l'objet vCenter de premier niveau.
- Une clé d'ingestion. Créez-en une sous **Paramètres du projet → Télémétrie & APM → Clés d'ingestion** et copiez sa valeur.

### Où exécuter l'agent

L'agent communique avec vCenter en HTTPS : il n'a donc pas besoin de tourner à proximité, et idéalement il ne devrait tourner ni sur la vCenter Server Appliance ni dans une VM du cluster qu'il surveille : si ce cluster tombe, votre supervision tombe avec lui. Une petite VM d'administration sur un matériel distinct, un hôte de supervision, ou toute machine qui exécute Docker (ou, sans Docker, toute machine Linux avec systemd) et joint vCenter sur TCP 443 est le bon endroit. L'écouteur syslog facultatif nécessite aussi que les hôtes ESXi joignent l'agent sur le port syslog (voir [Envoyer le syslog ESXi](#facultatif-envoyer-le-syslog-esxi)).

## Installer l'agent

:::steps
### Créer l'utilisateur vSphere en lecture seule

L'agent ne fait que lire : l'inventaire, les compteurs de performance et les statistiques vSAN. Donnez-lui un compte dédié avec le rôle intégré **Read-Only**, jamais un administrateur.

:::tabs
@tab vSphere Client
1. Créez le compte : ouvrez _Menu → Administration → Single Sign On → Users and Groups_, choisissez le domaine `vsphere.local` (ou votre source d'identité), cliquez sur **Add**, nommez l'utilisateur `oneuptime` et définissez un mot de passe. L'utilisateur est alors `oneuptime@vsphere.local`.
2. Attribuez le rôle : sélectionnez l'objet **vCenter Server** de premier niveau dans l'inventaire _Hosts and Clusters_, ouvrez l'onglet **Permissions**, cliquez sur **Add**, choisissez l'utilisateur, réglez le rôle sur **Read-Only** et cochez **Propagate to children**.
@tab govc
Depuis une machine disposant d'identifiants d'administrateur :

```bash
govc sso.user.create -p 'a-strong-password' -R ReadOnly oneuptime
govc permissions.set -principal oneuptime@vsphere.local -role ReadOnly -propagate=true /
```
@tab PowerCLI
Depuis une session connectée à vCenter en tant qu'administrateur :

```powershell
New-SsoPersonUser -UserName oneuptime -Password 'a-strong-password'
New-VIPermission -Entity (Get-Folder -NoRecursion) -Principal 'VSPHERE.LOCAL\oneuptime' -Role ReadOnly -Propagate:$true
```
@tab ESXi Host Client
Pour un hôte ESXi autonome (sans vCenter), créez l'utilisateur sous _Host → Manage → Security & Users → Users_ et donnez-lui le rôle Read-Only sous _Host → Manage → Security & Users → Permissions_. Ou, dans le shell de l'hôte, exécutez `esxcli system account add`, puis `esxcli system permission set --id oneuptime --role ReadOnly`.
:::

> [!IMPORTANT]
> La propagation est l'étape qu'on oublie. Le récepteur parcourt les datacenters, les clusters, les hôtes, les VM, les datastores et les pools de ressources, et chaque objet que l'utilisateur ne peut pas voir est omis sans bruit. Un rôle Read-Only attribué sur l'objet vCenter _sans_ propagation donne un inventaire vide, et un tableau de bord rempli de zéros.

### Installer et démarrer l'agent

Chaque instance de OneUptime sert le script d'installation et les fichiers de l'agent de sa propre version : les commandes ci-dessous les téléchargent depuis `https://oneuptime.com`, donc sur une instance auto-hébergée, remplacez cette adresse par votre URL. Le script d'installation est d'abord enregistré sous `install.sh`, pour que vous puissiez le lire avant de l'exécuter.

:::tabs
@tab install.sh
Téléchargez le script d'installation et exécutez-le sur la machine qui hébergera l'agent :

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent -o install.sh
bash install.sh
```

Le script demande votre URL OneUptime, la clé d'ingestion, un nom pour le vCenter, l'endpoint vCenter et les identifiants en lecture seule (il lit le mot de passe sans l'afficher), puis si l'agent IA peut appliquer des corrections (si oui, un utilisateur vSphere qui lui est propre et les VM qu'il ne doit jamais modifier). Il s'installe dans `/opt/oneuptime-vmware-agent`, écrit un fichier en `0600` nommé `.env` et démarre l'agent avec Docker Compose. Il met chaque valeur entre guillemets pour Docker Compose, telle que vous l'avez saisie : un mot de passe contenant `$`, `#`, des espaces ou des guillemets fonctionne donc tel que saisi. Relancer le script réutilise tout le contenu d'un `.env` existant au lieu de poser de nouveau les questions, et c'est ainsi que vous [mettez à jour l'agent](#mettre-à-jour-lagent).
@tab Docker Compose
Téléchargez `docker-compose.yml` et `otel-collector-config.yaml` depuis votre OneUptime dans un nouveau dossier :

```bash
mkdir oneuptime-vmware-agent && cd oneuptime-vmware-agent
curl -fsSLO https://oneuptime.com/install/vmware-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
```

Créez un fichier `.env` à côté. Il contient un mot de passe : gardez-le privé avec `chmod 600 .env` :

```bash title=".env"
ONEUPTIME_URL=YOUR_ONEUPTIME_URL
ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
VMWARE_VCENTER_NAME=my-vcenter
VCENTER_ENDPOINT=https://vcsa.example.com
VCENTER_USERNAME=oneuptime@vsphere.local
VCENTER_PASSWORD=a-strong-password
VCENTER_INSECURE_SKIP_VERIFY=true
VCENTER_COLLECTION_INTERVAL=2m
VMWARE_AGENT_CONTAINER_NAME=oneuptime-vmware-agent
VMWARE_AI_AGENT_CONTAINER_NAME=oneuptime-vmware-ai-agent
```

Un mot de passe contenant `$`, `#`, des espaces ou des guillemets se met entre guillemets simples (voir [vCenter refuse la connexion](#dépannage)). Démarrez l'agent :

```bash
docker compose up -d
```
@tab systemd
L'agent n'a pas besoin de Docker : c'est un binaire OpenTelemetry Collector et un fichier de configuration. Sur une machine Linux (x86_64 ou arm64) avec systemd 235 ou ultérieur (Ubuntu 18.04, Debian 10, RHEL 8 ou plus récent), exécutez la version de `otelcol-contrib` qu'épingle l'agent, avec le même `otel-collector-config.yaml`, comme service systemd. L'unité que l'agent fournit pour cela, [`oneuptime-vmware-agent-native.service`](https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service), exécute le collecteur sous un utilisateur éphémère non privilégié, sans capabilities et sans rien où il puisse écrire.

Téléchargez le collecteur, la configuration et l'unité, et installez-les dans `/opt/oneuptime-vmware-agent` :

```bash
cd "$(mktemp -d)"
VERSION=0.167.0   # the collector release the agent pins
ARCH=$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/')
curl -fL -o otelcol-contrib.tar.gz \
  https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v${VERSION}/otelcol-contrib_${VERSION}_linux_${ARCH}.tar.gz
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
curl -fsSL -o oneuptime-vmware-agent.service \
  https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service

sudo install -d -m 0755 /opt/oneuptime-vmware-agent
sudo tar --no-same-owner --preserve-permissions -xzf otelcol-contrib.tar.gz -C /opt/oneuptime-vmware-agent otelcol-contrib
sudo install -m 0644 otel-collector-config.yaml /opt/oneuptime-vmware-agent/otel-collector-config.yaml
sudo install -m 0644 oneuptime-vmware-agent.service /etc/systemd/system/oneuptime-vmware-agent.service
```

Les réglages vont dans `/opt/oneuptime-vmware-agent/.env` : les mêmes variables que le `.env` de l'installation Docker. Il contient un mot de passe : rendez-le lisible par root seul avant de l'ouvrir :

```bash
sudo touch /opt/oneuptime-vmware-agent/.env
sudo chmod 600 /opt/oneuptime-vmware-agent/.env
sudoedit /opt/oneuptime-vmware-agent/.env
```

Mettez-y ceci :

```bash
ONEUPTIME_URL=YOUR_ONEUPTIME_URL
ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
VMWARE_VCENTER_NAME=my-vcenter
VCENTER_ENDPOINT=https://vcsa.example.com
VCENTER_USERNAME="oneuptime@vsphere.local"
VCENTER_PASSWORD="a-strong-password"
VCENTER_INSECURE_SKIP_VERIFY=true
VCENTER_COLLECTION_INTERVAL=2m
```

systemd lit ce fichier, pas un shell : gardez le nom d'utilisateur et le mot de passe entre guillemets doubles, en écrivant chaque `\` comme `\\` et chaque `"` comme `\"` — `DOMAIN\user` devient `"DOMAIN\\user"` —, tandis que `$`, `#`, `'` et les espaces s'écrivent tels quels. C'est la forme que toutes les versions de systemd lisent de la même façon ; les plus anciennes (celle de RHEL 8, par exemple) suppriment une barre oblique inverse même entre guillemets simples. Démarrez ensuite l'agent, et faites-le démarrer à chaque démarrage de la machine :

```bash
sudo systemctl daemon-reload
sudo systemctl enable oneuptime-vmware-agent
sudo systemctl restart oneuptime-vmware-agent
```

Cette installation n'exécute que le collecteur : l'[agent IA](#agent-ia) n'est livré que sous forme d'image de conteneur. Exécutez un agent par vCenter : si vous quittez l'installation Docker, exécutez d'abord `docker compose down` là-bas, sinon chaque métrique arrive en double.
:::

### Vérifier l'installation

Vérifiez que l'agent tourne, et lisez les journaux du collecteur :

```bash
docker compose ps
docker logs -f oneuptime-vmware-agent
```

Installé avec systemd ? Vérifiez plutôt le service et son journal :

```bash
systemctl status oneuptime-vmware-agent --no-pager
sudo journalctl -u oneuptime-vmware-agent -f
```

Les journaux du collecteur doivent afficher cette ligne une fois qu'il a démarré :

```text
Everything is ready. Begin running and processing data.
```

### Trouver le vCenter dans OneUptime

Rien n'est envoyé avant la fin du premier parcours complet de l'inventaire : patientez donc un intervalle de collecte (2 minutes par défaut). Ouvrez ensuite **Produits → Infrastructure → VMware → Tous les vCenter** : le vCenter s'y trouve, avec ses datacenters, ses clusters, ses hôtes ESXi, ses machines virtuelles, ses datastores et ses pools de ressources. Sa page **Topologie** les dessine tous sur une seule carte, en marquant ce qui demande votre attention : voir [Topologie](/docs/telemetry/topology#ouvrir-la-carte-propre-à-une-ressource). Dans **Inventaire**, chaque VM, hôte ESXi, cluster et datastore est un élément nommé comme vCenter le nomme, avec sous le nom l'endroit où il se trouve : l'hôte et le cluster d'une VM, le cluster et le datacenter d'un hôte.
:::

## Variables d'environnement

Docker Compose les lit dans le `.env` situé à côté de `docker-compose.yml` ; l'installation systemd les lit dans `/opt/oneuptime-vmware-agent/.env`, et son unité fournit les mêmes valeurs par défaut.

| Variable | Obligatoire | Description |
| --- | --- | --- |
| `ONEUPTIME_URL` | Oui | Votre URL OneUptime, comme `https://oneuptime.com` ou votre instance auto-hébergée. Utilisez `http://` et son port si l'instance ne parle que HTTP. |
| `ONEUPTIME_INGESTION_KEY` | Oui | La clé d'ingestion de **Paramètres du projet → Télémétrie & APM → Clés d'ingestion**. |
| `VMWARE_VCENTER_NAME` | Non | Le nom du vCenter dans OneUptime, apposé sur chaque métrique comme attribut de ressource `vmware.vcenter.name`. Gardez-le stable : le modifier plus tard enregistre un second vCenter. Par défaut `vmware-vcenter`. |
| `VCENTER_ENDPOINT` | Oui | Le schéma et l'hôte du vCenter Server ou d'un hôte ESXi autonome, **sans** `/sdk`, comme `https://vcsa.example.com`. |
| `VCENTER_USERNAME` | Oui | L'utilisateur vSphere doté du rôle Read-Only, comme `oneuptime@vsphere.local` (ou `DOMAIN\user` pour une source d'identité Active Directory). |
| `VCENTER_PASSWORD` | Oui | Le mot de passe de cet utilisateur. S'il contient `$`, `#`, des espaces ou des guillemets, mettez-le entre guillemets simples dans le `.env` de l'installation Docker (`install.sh` le fait pour vous), et entre guillemets doubles dans celui de l'installation systemd (voir [Dépannage](#dépannage)). |
| `VCENTER_INSECURE_SKIP_VERIFY` | Non | `true` accepte le certificat auto-signé (VMCA) par défaut de vCenter ; `false` garde la vérification TLS active. Par défaut `false`. |
| `VCENTER_COLLECTION_INTERVAL` | Non | La fréquence de lecture de tout l'inventaire. Passez-la à `5m` ou `10m` pour les très grands vCenter. Par défaut `2m`. |
| `VMWARE_AGENT_CONTAINER_NAME` | Non | Le nom du conteneur du collecteur. Par défaut `oneuptime-vmware-agent`. L'agent d'un deuxième vCenter sur la même machine a besoin de ses propres noms : voir [Surveiller plusieurs vCenter](#surveiller-plusieurs-vcenter). Le script d'installation nomme les conteneurs d'un nouvel agent d'après son dossier, sauf si vous les définissez, et les conserve quand vous relancez le script. |
| `VMWARE_AI_AGENT_CONTAINER_NAME` | Non | Le nom du conteneur de l'agent IA. Par défaut `oneuptime-vmware-ai-agent`, et pour un deuxième agent un nom à côté de celui de son collecteur, par exemple `oneuptime-vmware-ai-agent-vcenter2`. |

Les réglages propres à l'agent IA se trouvent sous [Agent IA](#agent-ia).

## Ce que collecte l'agent

À chaque `VCENTER_COLLECTION_INTERVAL`, le récepteur parcourt tout l'inventaire vSphere et envoie une ressource OpenTelemetry par objet. L'identité de chaque objet se trouve dans ses **attributs de ressource** — `vcenter.datacenter.name`, `vcenter.cluster.name`, `vcenter.host.name`, `vcenter.vm.name` / `vcenter.vm.id`, `vcenter.datastore.name`, `vcenter.resource_pool.name` / `vcenter.resource_pool.inventory_path` — et l'agent ajoute `vmware.vcenter.name` par-dessus, si bien que OneUptime range tout sous votre vCenter :

| Objet vSphere | Identité (attributs de ressource) | Métriques |
| --- | --- | --- |
| Datacenter | `vcenter.datacenter.name` | `vcenter.datacenter.cluster.count`, `vcenter.datacenter.host.count`, `vcenter.datacenter.vm.count`, `vcenter.datacenter.datastore.count`, `vcenter.datacenter.disk.space`, `vcenter.datacenter.cpu.limit`, `vcenter.datacenter.memory.limit` |
| Cluster | + `vcenter.cluster.name` | `vcenter.cluster.cpu.effective`, `vcenter.cluster.cpu.limit`, `vcenter.cluster.memory.effective`, `vcenter.cluster.memory.limit`, `vcenter.cluster.host.count`, `vcenter.cluster.vm.count`, `vcenter.cluster.vm_template.count`, `vcenter.cluster.vsan.*` (débit, opérations, latence, congestions) |
| Hôte ESXi | + `vcenter.host.name` (et `vcenter.cluster.name` quand l'hôte est dans un cluster) | `vcenter.host.cpu.usage` / `.capacity` / `.utilization` / `.reserved`, `vcenter.host.memory.usage` / `.utilization` / `.capacity`, `vcenter.host.disk.latency.avg` / `.latency.max` / `.throughput`, `vcenter.host.network.usage` / `.throughput` / `.packet.rate` / `.packet.drop.rate` / `.packet.error.rate`, `vcenter.host.vsan.*`, `vcenter.host.alarm.count` |
| Machine virtuelle | + `vcenter.host.name`, `vcenter.vm.name`, `vcenter.vm.id` (UUID d'instance) ; `vcenter.resource_pool.*` ou `vcenter.virtual_app.*` | `vcenter.vm.disk.usage`, `vcenter.vm.disk.utilization`, `vcenter.vm.memory.usage` / `.utilization` / `.ballooned` / `.swapped` / `.swapped_ssd` ; VM allumées uniquement : `vcenter.vm.cpu.usage`, `vcenter.vm.cpu.readiness`, `vcenter.vm.cpu.utilization`, `vcenter.vm.disk.latency.avg` / `.latency.max` / `.throughput`, `vcenter.vm.network.*`, `vcenter.vm.vsan.*` |
| Modèle de VM | `vcenter.vm_template.name`, `vcenter.vm_template.id` | `vcenter.vm.disk.usage` uniquement |
| Datastore | + `vcenter.datastore.name` | `vcenter.datastore.disk.usage`, `vcenter.datastore.disk.utilization`, `vcenter.datastore.alarm.count` |
| Pool de ressources | + `vcenter.resource_pool.name`, `vcenter.resource_pool.inventory_path` | `vcenter.resource_pool.cpu.usage` / `.cpu.shares`, `vcenter.resource_pool.memory.usage` / `.memory.shares` / `.memory.ballooned` / `.memory.swapped` / `.memory.granted` |

Les métriques de comptage et de capacité se déclinent selon des **attributs de point de données**, qui sont précisément ce sur quoi vous filtrez et regroupez dans les critères de moniteur :

| Attribut | Valeurs | Porté par |
| --- | --- | --- |
| `direction` | `read` / `write` pour le disque, `transmitted` / `received` pour le réseau | Latence et débit disque, débit réseau et taux de paquets |
| `disk_state` | `available` / `used` | `vcenter.datastore.disk.usage`, `vcenter.vm.disk.usage`, `vcenter.datacenter.disk.space` |
| `status` | `red` / `yellow` / `green` / `gray` (le statut global de l'objet dans vSphere) | `vcenter.datacenter.cluster.count` / `.host.count` / `.vm.count` |
| `vcenter.alarm.state` | `red` / `yellow` | `vcenter.host.alarm.count`, `vcenter.datastore.alarm.count` |
| `power_state` | Hôtes : `on` / `off` / `standby` / `unknown` ; VM : `on` / `off` / `suspended` / `unknown` | `vcenter.datacenter.host.count` / `.vm.count`, `vcenter.cluster.vm.count` |
| `effective` | `true` / `false` (stockés sous forme de chaînes) | `vcenter.cluster.host.count` |
| `object` | L'instance de carte réseau, de disque ou de vCPU (comme `vmnic0`) | Séries disque et réseau par périphérique des hôtes et des VM |
| `cpu_reservation_type` | `total` / `used` | `vcenter.host.cpu.reserved` |
| `type` | Mémoire : `guest` / `host` / `overhead`, `private` / `shared` ; vSAN : `read` / `write` / `unmap` | Séries mémoire des pools de ressources, latence et opérations vSAN |

Les unités sont les unités OTLP propres au récepteur, que OneUptime met à l'échelle pour l'affichage : `MHz` pour l'utilisation et la capacité CPU, `%` pour l'utilisation et le CPU ready, `MiBy` pour la mémoire des hôtes, des VM et des pools de ressources, `By` pour la mémoire des clusters et des datacenters et pour tout l'espace disque, `ms` pour la latence disque des hôtes et des VM, et `us` (microsecondes) pour la latence vSAN. Dans les critères de moniteur, les attributs d'identité prennent un préfixe `resource.` (`resource.vcenter.host.name`, `resource.vmware.vcenter.name`), tandis que les attributs de point de données restent nus (`disk_state`, `power_state`, `status`).

OneUptime écrit aussi les débits de swap selon lesquels il évalue chaque VM et chaque pool de ressources, `oneuptime.vmware.vm.memory.swap_out.rate` / `.swap_in.rate` et `oneuptime.vmware.resource_pool.memory.swap_out.rate` / `.swap_in.rate`, à partir de ce qu'envoie le récepteur : voir [Mémoire en swap ne veut pas dire swap en cours](#mémoire-en-swap-ne-veut-pas-dire-swap-en-cours).

`vcenter.host.memory.capacity`, `vcenter.host.alarm.count` et `vcenter.datastore.alarm.count` sont désactivées par défaut en amont ; la configuration fournie les active. OneUptime divise par la première pour l'utilisation mémoire des hôtes, et les deux autres disent quels hôtes et quels datastores ont une alarme dans vCenter : elles sont arrivées avec la version 0.167.2 de l'agent, et un agent plus ancien dit seulement à OneUptime combien d'hôtes d'un datacenter ont un problème. Un commentaire dans `otel-collector-config.yaml` liste les autres métriques facultatives (`vcenter.vm.cpu.time`, `vcenter.vm.memory.granted`, `vcenter.host.memory.active`, `vcenter.host.memory.ballooned`, `vcenter.host.memory.granted`, `vcenter.vm.network.broadcast.packet.rate`, `vcenter.vm.network.multicast.packet.rate`) : activez n'importe laquelle de la même manière.

### État d'alimentation des VM

Le récepteur n'envoie aucune métrique d'état d'alimentation pour une VM. Il envoie `vcenter.vm.cpu.*` **uniquement pour les VM allumées** : OneUptime déduit donc l'état de ce qui est arrivé dans chaque collecte. Une VM qui a remonté des métriques CPU est **Powered on** ; une VM qui n'a remonté que l'utilisation mémoire et disque est **Hors tension** (ou suspendue : vSphere ne distingue pas les deux ici). Les modèles de VM n'ont pas d'état d'alimentation. Cela lit **une collecte entière à la fois**, c'est pourquoi le `sending_queue.batch` fourni sur l'exportateur a un grand `min_size` et, à dessein, `max_size: 0` (sans plafond) : une collecte répartie sur deux exports remettrait à zéro les comptages d'inventaire et ferait passer des VM à « éteintes ». Conservez les réglages de batch tels que livrés.

## Le vCenter dans OneUptime

![La vue d'ensemble du vCenter montrant le nombre de datacenters, de clusters, d'hôtes ESXi, de machines virtuelles et de datastores, ainsi que le CPU des hôtes, la mémoire des hôtes, l'utilisation des datastores et le CPU ready des VM](/docs/static/images/VMwareVCenterOverview.png)

La page **Vue d'ensemble** répond d'abord à la question « ce vCenter est-il en bonne santé ». Son en-tête dit si les données arrivent et comment va le vCenter : **Sain**, **Dégradé** tant que quelque chose demande un coup d'œil, **Défaillant** tant que quelque chose demande quelqu'un tout de suite, ou **Santé inconnue** tant que le vCenter est déconnecté, car son dernier rapport n'est plus la vérité. Ses puces comptent les datacenters, les clusters, les hôtes ESXi que vCenter joint sur l'ensemble, les VM allumées sur l'ensemble, les modèles et les datastores, et toutes sauf les datacenters ouvrent leur liste.

Vient ensuite **Attention requise** : tout ce qui demande quelqu'un, le plus urgent d'abord, chaque élément avec sa raison et à un pas de sa page. Un hôte ESXi que vCenter ne joint plus, un datastore plein à plus de 90 % et une VM dont l'hôte met la mémoire en swap en ce moment sont critiques. Un hôte occupé à plus de 90 %, un datastore plein à plus de 80 %, une VM qui attend un CPU libre, dont l'hôte reprend la mémoire, ou qui relit de la mémoire en swap ou en garde plus de 1 GiB, et un cluster avec des hôtes non effectifs ou sans la mémoire pour en perdre un demandent un coup d'œil. Ce que vCenter lui-même signale sur un objet y figure aussi : voir [Problèmes signalés par vCenter](#problèmes-signalés-par-vcenter). Votre projet peut modifier ou désactiver chacun de ces seuils : voir [Règles de santé](#règles-de-santé). Quand rien ne demande d'attention, il n'y a pas de carte.

En dessous viennent les hôtes effectifs, le CPU et la mémoire des hôtes pondérés par la capacité, le datastore le plus plein et le pire temps de CPU ready d'une VM, avec leurs graphiques ; **Hôtes ESXi**, l'état et la charge de chaque hôte à un pas de sa page ; et les plus grands consommateurs.

### Ce que dit l'état d'un hôte

vCenter ne remonte l'utilisation du CPU et de la mémoire d'un hôte que tant que l'hôte est connecté et en marche, et un hôte ESXi en marche utilise toujours de la mémoire. Un hôte qui ne remonte aucune utilisation est donc arrêté, et ce que compte son datacenter (hôtes avec lesquels vCenter a perdu le contact, hôtes hors tension et hôtes en veille) dit de quelle manière :

| État | Quand |
| --- | --- |
| **Connecté** | vCenter le joint et il remonte ce qu'il utilise. Il demande un coup d'œil tant que son CPU ou sa mémoire est occupé à plus de 90 % ou que vCenter signale un problème sur lui. |
| **Ne répond pas** | vCenter a perdu le contact avec lui : il a planté, perdu son alimentation ou son réseau de gestion, ou a été déconnecté. Critique : ses VM affichent **Déconnecté** et sont arrêtées, sauf si vSphere HA les a redémarrées ailleurs. |
| **Hors tension** | Quelqu'un l'a mis hors tension depuis vCenter. Pas un problème en soi. |
| **En veille** | vSphere DPM l'a mis en veille pour économiser de l'énergie, et le réveille quand le cluster en a besoin. Pas un problème en soi. |
| **Hors tension ou en veille** | Il ne remonte aucune utilisation, et son datacenter a des hôtes hors tension et d'autres en veille. |
| **Aucune utilisation signalée** | Il ne remonte aucune utilisation, et ce que compte son datacenter ne dit pas pourquoi. Il demande un coup d'œil. |
| **Ne remonte plus de données** | vCenter ne l'a pas remonté depuis plus de 15 minutes. |

### Problèmes signalés par vCenter

vCenter déclenche des alarmes sur les hôtes, les VM, les clusters et les datastores, et liste des problèmes de configuration, comme SSH resté activé ou un cluster qui ne peut pas basculer. **Attention requise** nomme l'objet et le problème, sa liste le dit sous le statut de l'objet, les objets touchés d'abord, et la page de l'objet les liste tous sous **Problèmes dans vCenter**. Ce qu'il y a à dire dépend de ce qui collecte le vCenter :

| Collecté par | Ce que dit OneUptime |
| --- | --- |
| Une sonde, à partir de la version 19.1.0 | Chaque problème par son nom, si c'est une alarme ou un problème de configuration, critique ou un avertissement, depuis quand, et si quelqu'un l'a pris en compte dans vCenter |
| L'agent VMware, à partir de la version 0.167.2 | Combien d'alarmes critiques et d'avertissement a chaque hôte et chaque datastore ; pour les VM et les clusters, seulement combien ont un problème critique dans un datacenter |
| Un agent ou une sonde plus ancien | Combien d'hôtes, de VM et de clusters d'un datacenter ont un problème |

Là où OneUptime ne sait pas lesquels, la liste et la page de l'objet disent comment le savoir : mettez à niveau l'agent, [laissez une sonde collecter le vCenter](/docs/telemetry/vmware-agentless), ou regardez sous _Monitor → Issues and Alarms_ dans le vSphere Client. Le rôle Read-Only suffit pour tout cela.

Ce que OneUptime dit déjà n'est pas dit deux fois : les alarmes d'un hôte que vCenter ne joint plus, les alarmes de CPU et de mémoire d'un hôte occupé et l'alarme d'utilisation d'un datastore plein ne figurent que sous **Problèmes dans vCenter**, tout comme les avertissements d'une VM. OneUptime ne fait que lire les alarmes : prenez-les en compte ou réinitialisez-les dans vCenter.

### Mémoire en swap ne veut pas dire swap en cours

`vcenter.vm.memory.swapped` indique quelle part de la mémoire d'une VM se trouve dans le fichier de swap de son hôte. ESXi laisse une page en swap à cet endroit jusqu'à ce que la VM y accède à nouveau, si bien qu'une VM peut garder quelques MiB en swap pendant des semaines après la fin de la pression mémoire qui les y a mis. La mémoire restée d'avant n'est pas un problème en soi : l'hôte qui met de la mémoire en swap en ce moment, si.

Lorsqu'une sonde collecte le vCenter, elle lit les débits de swap propres à vSphere, `mem.swapoutRate` et `mem.swapinRate`, en moyenne depuis la collecte précédente : ils captent aussi la mémoire mise en swap puis relue entre deux rapports. Le récepteur `vcenter` de l'agent n'envoie pas de débit de swap : pour un vCenter que collecte l'agent, OneUptime déduit donc le débit de la façon dont la mémoire en swap d'une VM change entre deux rapports. La page d'une VM indique dans quel sens sa mémoire évolue, sous **Swap en cours**, et d'où vient le débit : **Mesuré par vSphere** ou **Calculé à partir des deux derniers rapports**. Avec les règles par défaut :

| Mémoire en swap d'une VM | Ce que dit Attention requise |
| --- | --- |
| L'hôte la met en swap en ce moment | Critique |
| La VM relit de la mémoire en swap plus vite que 1 MiB/s | Demande un coup d'œil |
| Elle reste stable, à plus de 1 GiB | Demande un coup d'œil, comme mise en swap plus tôt |
| Elle reste stable, à 1 GiB ou moins | Rien |

Un débit calculé demande deux rapports espacés de moins de 15 minutes : le premier rapport d'une VM, ou un rapport après une interruption, dit donc seulement combien de mémoire est en swap. Un pool de ressources ne demande un coup d'œil que tant que sa mémoire est mise en swap ; vSphere n'a pas de débit de swap propre pour un pool, son débit est donc toujours calculé.

OneUptime écrit le débit selon lequel il évalue sous forme de métriques propres, `oneuptime.vmware.vm.memory.swap_out.rate` et `oneuptime.vmware.resource_pool.memory.swap_out.rate` (et leurs équivalents `swap_in`), qu'une sonde ou l'agent collecte le vCenter. Les [modèles d'alerte](/docs/monitor/vmware-monitor#modèles-dalerte-prédéfinis) **VM Memory Swapping** et **Resource Pool Memory Swapping** les lisent.

### Règles de santé

Chaque seuil ci-dessus est une règle que votre projet peut modifier : ouvrez **Produits → Infrastructure → VMware**, puis **Paramètres → Règles de santé**. Les règles s'appliquent à chaque vCenter du projet, sauf s'il a des [règles qui lui sont propres](#règles-pour-un-vcenter-un-cluster-un-hôte-ou-une-vm) : **Attention requise**, la page de chaque objet, la colonne Statut et les barres des listes, et la Topologie. Les tuiles de la Vue d'ensemble qui font la moyenne sur les hôtes ou les VM gardent leurs propres seuils. Laissez un seuil vide pour désactiver sa règle. Ce qui n'a pas de seuil est toujours affiché : un hôte que vCenter ne joint plus, un cluster sans la mémoire pour perdre un hôte, et les problèmes que vCenter signale.

| Carte | Règle | Par défaut |
| --- | --- | --- |
| **Hôtes ESXi chargés** | CPU, mémoire | Un avertissement au-delà de 90 % pour chacun |
| **Datastores pleins** | Espace utilisé | Un avertissement au-delà de 80 %, critique au-delà de 90 % |
| **Swap des VM** | Swap sortant en cours | Critique au-delà de 0 KiB/s : le moindre swap sortant |
| **Swap des VM** | Relecture de la mémoire en swap | Un avertissement au-delà de 1024 KiB/s |
| **Swap des VM** | Mise en swap plus tôt, aucun swap en cours | Un avertissement au-delà de 1024 MiB |
| **Ballooning et CPU Ready des VM** | Mémoire récupérée par ballooning, CPU ready | Un avertissement au-delà de 0 MiB (le moindre ballooning), au-delà de 10 % |
| **Swap des pools de ressources** | Swap sortant en cours | Un avertissement au-delà de 0 KiB/s : le moindre swap sortant |

Les valeurs par défaut sont les seuils auxquels les [modèles d'alerte](/docs/monitor/vmware-monitor#modèles-dalerte-prédéfinis) se déclenchent : VM Memory Swapping se déclenche tant que l'hôte met la mémoire d'une VM en swap, et VM Swapped Memory High dès que plus de 1 GiB reste dans le fichier de swap. Modifier une règle change ce que les pages marquent, pas vos moniteurs, qui gardent leurs propres critères.

**Durée minimale.** Chaque carte peut attendre avant de marquer un objet : ouvrez **Plus de champs** sur la carte et renseignez **Durée minimale (minutes)**. Un objet n'est alors marqué qu'une fois que chaque rapport de cette durée a dépassé le seuil, si bien qu'un hôte chargé pendant un seul rapport n'est pas signalé comme un hôte chargé en permanence. Avec 0, la valeur par défaut, seul le dernier rapport compte ; l'attente la plus longue est de 30 minutes. **Attention requise** indique, pour une règle avec durée minimale, depuis quand sa condition est remplie.

#### Règles pour un vCenter, un cluster, un hôte ou une VM

Sous **Remplacements**, en bas de la même page, **Ajouter un remplacement** donne à un vCenter, un cluster, un hôte ESXi ou une VM des règles qui lui sont propres : un vCenter de labo qui ne doit jamais alerter personne, ou un cluster d'hôtes de traitement par lots censé tourner à pleine charge. Choisissez où elles s'appliquent, puis les règles qu'elles modifient ; chaque règle indique ce qu'elle remplace. Les règles qu'un remplacement ne contient pas restent telles quelles.

Règle par règle, le remplacement le plus spécifique l'emporte : celui d'une VM sur celui de son hôte, celui d'un hôte sur celui de son cluster, celui d'un cluster sur celui de son vCenter, et celui d'un vCenter sur les règles du projet. Les règles d'un cluster évaluent aussi ses hôtes, leurs VM et ses pools de ressources, et les règles d'un hôte évaluent ses VM ; un datastore suit celles de son vCenter. Chaque ligne de **Remplacements** indique à quoi elle s'applique, dans quel vCenter, et ce qu'elle modifie. Supprimez-en une pour rendre l'objet aux règles plus générales.

### Hôtes ESXi

![La page des hôtes listant chaque hôte ESXi avec son cluster, son datacenter, son utilisation CPU et mémoire](/docs/static/images/VMwareHosts.png)

La liste **Hôtes** donne l'état de chaque hôte, avec en dessous la raison pour laquelle il demande un coup d'œil, et son CPU et sa mémoire, en orange au-delà de 90 %. Sélectionnez un hôte pour ouvrir sa page. Elle répond à ce que répond la page d'un hôte hors de VMware, avec ce que vCenter sait d'un hyperviseur :

- **Vue d'ensemble** : **Attention requise** pour l'hôte et les VM qu'il exécute ; le CPU, la mémoire, la latence du disque le plus lent et le débit réseau sur la plage de temps que vous choisissez, en tuiles et en graphiques (faites glisser sur un graphique pour zoomer) ; les incidents et alertes ouverts sur l'hôte ; ses machines virtuelles les plus chargées, celles qui attendent un CPU physique étant signalées ; ses cartes réseau physiques et ses périphériques de stockage, les erreurs de paquets et les disques lents étant signalés ; les alertes d'hôte activées ; et les détails de l'hôte.
- **Machines virtuelles** : les VM et les modèles de l'hôte, avec leur état, leur pool de ressources, leur CPU ready, leur CPU et leur mémoire.
- **Métriques** : les séries CPU, mémoire, réseau et disque de l'hôte en graphiques, par carte réseau et par périphérique de stockage, chacun s'ouvrant dans l'explorateur de métriques.
- **Journaux** : le syslog de l'hôte lui-même, dès qu'il l'envoie (voir [Envoyer le syslog ESXi](#facultatif-envoyer-le-syslog-esxi)). D'ici là, l'onglet donne les commandes qui dirigent cet hôte, ou tout son cluster, vers l'agent. Un vCenter qu'une sonde collecte n'a pas de syslog, car une sonde ne le reçoit pas.

Quand vCenter cesse de signaler un hôte, la page le dit au-dessus de ses onglets, avec le moment où vCenter l'a signalé pour la dernière fois. Après 15 minutes sans rapport, l'hôte quitte l'inventaire : sa page le dit alors, et affiche toujours ses métriques précédentes.

Les six alertes d'hôte (un hôte qui ne répond pas, saturation du CPU et de la mémoire, latence disque élevée, erreurs de paquets réseau et paquets abandonnés) surveillent chacune tous les hôtes du vCenter et se déclenchent pour chaque hôte qui dépasse leur seuil. La carte **Alertes d'hôte** sur la page d'un hôte indique celles qui sont activées, et son bouton ouvre les **Recommandations** du vCenter avec les manquantes déjà sélectionnées : créez-les là, une fois, pour tous les hôtes.

### Machines virtuelles

![La page des machines virtuelles listant chaque VM avec son hôte, son état d'alimentation, son cluster, son pool de ressources, son CPU ready, son CPU et sa mémoire](/docs/static/images/VMwareVirtualMachines.png)

Les machines virtuelles éteintes et les modèles sont listés aussi. vCenter ne remonte les compteurs CPU que pour les VM allumées : leurs colonnes CPU affichent donc N/A plutôt qu'un zéro trompeur.

La page d'une VM dit ce qu'elle fait (**En cours d'exécution**, **Hors tension**, **Modèle**, ou **Déconnecté** tant que vCenter ne joint pas son hôte) et où elle tourne, son hôte et son cluster à un pas. Sa **Vue d'ensemble** comporte **Attention requise** pour la VM, son CPU, son CPU ready, sa mémoire et son disque, les incidents et alertes ouverts sur elle, celles des huit alertes de VM qui sont activées, et ses détails, avec la quantité de sa mémoire qui est en swap et si l'hôte la déplace en ce moment (**Swap en cours**). **Métriques** contient ses graphiques.

### Datastores

![La page des datastores listant chaque datastore avec sa capacité utilisée et totale et une barre d'utilisation](/docs/static/images/VMwareDatastores.png)

La page d'un datastore dit à quel point il est plein, en rouge au-delà de 90 % et en orange au-delà de 80 %, combien d'espace reste libre et, tant qu'il grandit, combien de jours restent avant qu'il soit plein. Elle liste les incidents et alertes ouverts sur lui, et celles de ses deux alertes de capacité qui sont activées.

### Clusters

La page d'un cluster dit s'il est **Sain**, **Dégradé** ou **Défaillant** : combien de ses hôtes sont effectifs, quelle part de son CPU et de sa mémoire effectifs ses hôtes utilisent, et si ses autres hôtes pourraient reprendre les VM de son plus gros hôte (**Panne d'hôte**). Son **Attention requise** inclut ses hôtes et leurs VM, ses onglets **Hôtes ESXi** et **Machines virtuelles** les listent, et **Alertes de cluster** indique celles de ses trois alertes qui sont activées.

Une page dont les données ne peuvent pas être lues le dit, avec **Réessayer**, et une liste le dit dans son tableau, avec **Actualiser**.

## Facultatif — Envoyer le syslog ESXi

Par défaut, l'agent n'envoie que des métriques : la page **Journaux** du vCenter reste donc vide. Les hôtes ESXi (et vCenter lui-même) peuvent transférer leur syslog vers n'importe quel écouteur, et le `otel-collector-config.yaml` fourni contient une paire de récepteurs `syslog` commentée (TCP et UDP sur le port 5514, RFC 3164 : le format propre à ESXi), reliée à un pipeline `logs` commenté qui appose `vmware.vcenter.name` pour que les journaux arrivent sur votre vCenter.

:::steps
### Activer les récepteurs

Décommentez les deux récepteurs `syslog/*` et le pipeline `logs` dans `otel-collector-config.yaml`.

### Ouvrir le port

Décommentez le bloc `ports:` dans `docker-compose.yml` pour que la machine publie `5514/tcp` et `5514/udp`, puis exécutez `docker compose up -d`. Avec systemd, il n'y a aucun port à publier, puisque le collecteur écoute sur la machine elle-même : exécutez plutôt `sudo systemctl restart oneuptime-vmware-agent`. Ouvrez le port dans le pare-feu de la machine pour le réseau d'administration ESXi.

### Pointer chaque hôte ESXi vers l'agent

Dans le vSphere Client, sélectionnez l'hôte, ouvrez _Configure → System → Advanced System Settings_, modifiez `Syslog.global.logHost` et réglez-le sur `udp://<agent-host>:5514` (ou `tcp://<agent-host>:5514` ; séparez plusieurs cibles par des virgules). Autorisez ensuite le trafic sortant sous _Configure → System → Firewall → Edit → syslog_. Ou, sur chaque hôte, avec `esxcli` :

```bash
esxcli system syslog config set --loghost='udp://<agent-host>:5514'
esxcli system syslog reload
esxcli network firewall ruleset set --ruleset-id=syslog --enabled=true
```

Avec PowerCLI, sur tout un cluster : `Get-VMHost | Get-AdvancedSetting -Name Syslog.global.logHost | Set-AdvancedSetting -Value 'udp://<agent-host>:5514' -Confirm:$false`.
:::

Un récepteur syslog n'écoute que sur un seul transport, c'est pourquoi TCP et UDP sont deux récepteurs : laissez-en un commenté si vous n'avez besoin que de l'autre. Pour le syslog TLS (`ssl://`), terminez-le devant l'agent ; le récepteur lui-même parle TCP et UDP en clair. L'image standard du collecteur lit le syslog tel quel : aucune image personnalisée n'est nécessaire.

## Étiqueter le vCenter avec des étiquettes de projet

Un attribut de ressource qui commence par `oneuptime.label.` devient une étiquette de projet sur le vCenter : `oneuptime.label.<dimension>=<value>` correspond à l'étiquette `<dimension>:<value>`. Ajoutez les attributs au processeur `resource` dans `otel-collector-config.yaml`, à côté de `vmware.vcenter.name` :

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

Le collecteur ne lit sa configuration qu'au démarrage : exécutez `docker compose restart oneuptime-vmware-agent`, ou `sudo systemctl restart oneuptime-vmware-agent` avec systemd. Le vCenter affiche alors les étiquettes `team:platform` et `env:production`. Les étiquettes sont comparées sans tenir compte de la casse : une étiquette `Production` existante est donc réutilisée plutôt que dupliquée, et l'agent ne retire jamais une étiquette que quelqu'un a ajoutée dans OneUptime.

## Surveiller plusieurs vCenter

Un agent lit un vCenter. Pour en surveiller plusieurs depuis la même machine, installez chacun dans son propre dossier, avec son propre `.env` et ses propres noms de conteneur, car deux conteneurs ne peuvent pas partager un nom :

```bash
INSTALL_DIR=/opt/oneuptime-vmware-agent-vcenter2 bash install.sh
```

Le script nomme les conteneurs de l'agent d'après le dossier : `oneuptime-vmware-agent-vcenter2` et `oneuptime-vmware-ai-agent-vcenter2`. Pour les choisir vous-même, définissez `VMWARE_AGENT_CONTAINER_NAME` et `VMWARE_AI_AGENT_CONTAINER_NAME` quand vous le lancez. Il enregistre les noms dans le `.env` de cet agent, de sorte qu'ils sont conservés quand vous relancez le script pour mettre à jour l'agent, et qu'un agent dont vous avez un jour modifié le `container_name` dans `docker-compose.yml` garde ce nom. Donnez à chaque dossier un nom qui lui est propre : Docker Compose nomme un projet d'après son seul dossier, si bien que le script refuse un dossier nommé comme un autre qui exécute déjà un agent ailleurs. Avec Docker Compose, définissez plutôt les noms dans le `.env` de chaque agent.

L'unité systemd suppose `/opt/oneuptime-vmware-agent` : pour un autre dossier, enregistrez-la sous un autre nom, par exemple `oneuptime-vmware-agent-vcenter2.service`, et modifiez son `WorkingDirectory`. Passez le dossier au script de diagnostic avec `-d`.

Si le premier agent publie le port [syslog](#facultatif-envoyer-le-syslog-esxi), publiez celui du second sur un autre, par exemple `5515:5514`, et dirigez vers lui les hôtes de ce vCenter. L'installation sans Docker n'exécute aucun conteneur : un second agent y est une seconde unité, enregistrée sous un autre nom, dont `EnvironmentFile` et `ExecStart` nomment son propre dossier, et dont le collecteur expose ses propres métriques sur un autre port que `8890`.

## Exécuter comme service systemd

L'installation Docker peut aussi tourner sous systemd, pour démarrer avec la machine et redémarrer en cas d'échec. Son unité enveloppe Docker Compose et suppose que l'agent se trouve dans `/opt/oneuptime-vmware-agent`, là où le script d'installation le place :

```bash
sudo curl -fsSL https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent.service -o /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-vmware-agent
```

L'installation sans Docker est déjà un service systemd, avec sa propre unité.

## Mettre à jour l'agent

L'agent signale comme **Version de l'agent** la version du collecteur qu'épinglent ses fichiers. Lorsque celle-ci est plus ancienne que la version qu'épingle cette version de OneUptime, un signe d'avertissement apparaît à côté sur la page **Vue d'ensemble** du vCenter. Sélectionnez-le pour voir ces commandes. Un agent installé avant que ses fichiers ne signalent une version n'en affiche aucune tant qu'il n'a pas été mis à jour de cette façon.

Le collecteur est épinglé dans `docker-compose.yml` (ou, sans Docker, par la version que vous avez téléchargée) et sa configuration est un fichier situé à côté : tirer les images ne suffit donc pas à faire avancer l'agent :

:::tabs
@tab install.sh
Relancez `install.sh` : il réutilise chaque valeur de votre `.env` existant (aucune question n'est reposée), actualise `docker-compose.yml` et `otel-collector-config.yaml`, et recrée l'agent pour que le collecteur lise sa nouvelle configuration. Un agent installé hors de `/opt/oneuptime-vmware-agent` a besoin de son dossier, `INSTALL_DIR=<folder> bash install.sh`, et conserve ses noms de conteneur.

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent -o install.sh
bash install.sh
```
@tab Docker Compose
Dans le dossier de l'agent, téléchargez de nouveau les deux fichiers (et refaites toute modification que vous y aviez apportée), puis tirez les images et recréez l'agent :

```bash
curl -fsSLO https://oneuptime.com/install/vmware-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
docker compose pull
docker compose up -d --force-recreate
```
@tab systemd
Relancez les commandes d'installation : elles téléchargent la version qu'épingle ce OneUptime avec le dernier `otel-collector-config.yaml` et la dernière unité, et laissent votre `.env` tel quel (refaites toute modification apportée à la configuration). Redémarrez ensuite le service :

```bash
cd "$(mktemp -d)"
VERSION=0.167.0   # the collector release the agent pins
ARCH=$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/')
curl -fL -o otelcol-contrib.tar.gz \
  https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v${VERSION}/otelcol-contrib_${VERSION}_linux_${ARCH}.tar.gz
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
curl -fsSL -o oneuptime-vmware-agent.service \
  https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service

sudo install -d -m 0755 /opt/oneuptime-vmware-agent
sudo tar --no-same-owner --preserve-permissions -xzf otelcol-contrib.tar.gz -C /opt/oneuptime-vmware-agent otelcol-contrib
sudo install -m 0644 otel-collector-config.yaml /opt/oneuptime-vmware-agent/otel-collector-config.yaml
sudo install -m 0644 oneuptime-vmware-agent.service /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo systemctl restart oneuptime-vmware-agent
```
:::

## Désinstaller l'agent

:::tabs
@tab Docker Compose
```bash
cd /opt/oneuptime-vmware-agent
docker compose down
```
@tab systemd
```bash
sudo systemctl disable --now oneuptime-vmware-agent
sudo rm /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo rm -r /opt/oneuptime-vmware-agent
```
:::

Retirez ensuite la permission de l'utilisateur `oneuptime` dans vCenter si vous n'en avez plus besoin, ainsi que l'utilisateur propre à l'agent IA si vous en avez créé un.

## Agent IA

Le `docker-compose.yml` de l'agent exécute aussi l'**Agent IA VMware**, `oneuptime-vmware-ai-agent` (image `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`). Pendant que OneUptime AI enquête sur un incident ou une alerte sur ce vCenter, elle exécute à travers lui des commandes `govc` en lecture seule — `govc vm.info web-01`, `govc events -n 50 /DC/vm/web-01`, `govc metric.sample -n 12 /DC/vm/web-01 cpu.usage.average` — et, uniquement si vous l'autorisez, applique des corrections comme le rallumage d'une VM. Il s'enregistre comme le vCenter nommé `VMWARE_VCENTER_NAME`, comme le collecteur, et apparaît sur la page **IA → Agent IA** du vCenter dans OneUptime.

- **Les enquêtes IA sont activées par défaut.** Dès que l'agent se connecte, OneUptime AI enquête avec lui sur les incidents et les alertes de ce vCenter, et la page **Vue d'ensemble** du vCenter affiche l'état de l'agent. Pour arrêter, définissez `ONEUPTIME_AI_INVESTIGATION=false` là où l'agent s'exécute (**Modifier**, sous **Ce que l'IA peut faire** sur la page de l'agent IA, montre comment), ou ne lancez pas l'agent.
- **Le rôle vSphere est la limite stricte.** Les enquêtes se connectent avec l'utilisateur **Read-Only** du collecteur (`VCENTER_USERNAME` / `VCENTER_PASSWORD`), qui peut lire et rien d'autre. Les corrections nécessitent un utilisateur propre à l'agent IA dont le rôle peut allumer, éteindre et réinitialiser les VM (`VirtualMachine.Interact.PowerOn`, `PowerOff` et `Reset`), attribué uniquement sur les dossiers que l'IA peut corriger et défini comme `ONEUPTIME_AI_VCENTER_USERNAME` / `ONEUPTIME_AI_VCENTER_PASSWORD`.
- Il est en **lecture seule**, sauf si vous définissez `ONEUPTIME_AI_ALLOW_WRITES=true` ; `ONEUPTIME_AI_WRITE_TARGETS` (noms de VM et d'hôtes ou chemins d'inventaire) limite ce qu'une correction peut toucher. Il ne modifie jamais la VM nommée d'après l'hôte de `VCENTER_ENDPOINT` — normalement l'appliance vCenter — et ne reconnaît l'appliance que par ce nom : quand `VCENTER_ENDPOINT` est une adresse IP, ou que la VM de l'appliance porte un autre nom, ajoutez cette VM à `ONEUPTIME_AI_PROTECTED_TARGETS`, avec la VM sur laquelle tourne l'agent. `ONEUPTIME_AI_FIXES`, dans le même `.env`, indique comment les corrections s'exécutent — `ask-for-approval` (une personne approuve chacune), `automatic` ou `bypass-approval` — et la page de l'agent IA l'affiche en lecture seule ([Ce que l'IA peut faire, défini par l'agent](/docs/ai/infrastructure-ai-agents#ce-que-lia-peut-faire-défini-par-lagent)).
- Pour vérifier le certificat de vCenter au lieu d'ignorer la vérification, montez son AC dans le conteneur et définissez `VCENTER_CA_FILE` ; sur un vCenter avec plusieurs datacenters, définissez `GOVC_DATACENTER`.
- Il s'exécute en UID 1000 sans capabilities, et n'exécute jamais d'opérations invité, de snapshots, `esxcli` ni rien qui crée ou détruise une VM. Supprimez le service `oneuptime-vmware-ai-agent` de `docker-compose.yml` si vous n'utilisez pas OneUptime AI.
- L'installation sans Docker n'a pas d'agent IA : il n'est livré que sous forme d'image de conteneur. Pour en ajouter un, exécutez-le avec Docker sur n'importe quelle machine qui joint vCenter — téléchargez `docker-compose.yml`, écrivez à côté un `.env` avec les réglages de `/opt/oneuptime-vmware-agent/.env`, entre guillemets simples comme le veut Docker Compose, et démarrez l'agent IA seul avec `docker compose up -d oneuptime-vmware-ai-agent` (pas le collecteur, qui tourne déjà).

Ce qu'il peut exécuter, comment fonctionnent les corrections et comment le dépanner : [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#vmware-vcenter). Le README de l'agent contient les commandes exactes pour le rôle de corrections.

## Dépannage

:::details Exécutez d'abord le script de diagnostic
L'agent est livré avec un script, [`troubleshoot.sh`](https://oneuptime.com/install/vmware-agent/troubleshoot.sh), qui vérifie toute la chaîne : le runtime de conteneurs, si vCenter répond et accepte les identifiants, le nom du vCenter apposé sur chaque métrique, la forme du jeton, les métriques propres au collecteur, et si OneUptime accepte la clé d'ingestion. Cette dernière vérification est la plus importante. OneUptime refuse une clé erronée avec `401` (`422` pour une clé désactivée ou une clé de navigateur), et le collecteur traite les deux comme définitifs : il supprime le lot et journalise une seule erreur `Exporting failed`, facile à manquer alors que le conteneur reste en bonne santé. Le script interroge `GET <url>/otlp/v1/validate` depuis le réseau de l'agent pour obtenir directement `200` (valide) ou `401` (invalide), en se rabattant sur `POST /fluentd/v1/logs` avec les serveurs plus anciens, et demande `<VCENTER_ENDPOINT>/sdk/vimServiceVersions.xml` de la même façon : les échecs DNS, pare-feu et TLS apparaissent exactement comme le collecteur les rencontre.

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-vmware-agent
```

Il se termine par un verdict qui nomme la cause la plus probable.
:::

:::details Installé sans Docker
Le script de diagnostic a besoin de Docker. Sans lui, le collecteur tourne sur la machine elle-même : vérifiez donc directement la même chaîne, à savoir le service et son journal, l'API de vCenter sur le chemin réseau du collecteur, si OneUptime accepte la clé d'ingestion (`"valid":true` avec `"keyType":"Server"`), et les compteurs propres au collecteur, qu'il sert sur `127.0.0.1:8890` plutôt que `8888` pour pouvoir tourner à côté d'un autre collecteur :

```bash
systemctl status oneuptime-vmware-agent --no-pager
sudo journalctl -u oneuptime-vmware-agent -n 100 --no-pager
curl -sk https://<vcenter-host>/sdk/vimServiceVersions.xml
curl -s -H "x-oneuptime-token: <key>" https://<oneuptime-host>/otlp/v1/validate
curl -s http://127.0.0.1:8890/metrics | grep -E 'otelcol_(receiver_accepted|exporter_sent|exporter_send_failed)_metric_points'
```

Le journal se lit comme celui du conteneur : les entrées ci-dessous s'appliquent. Un service qui redémarre sans cesse journalise pourquoi : `Failed with result 'resources'` signifie que systemd ne peut pas lire `/opt/oneuptime-vmware-agent/.env`, et `cannot unmarshal the configuration` ou `requires positive value` signifie qu'une valeur qu'il contient n'est pas acceptée par le collecteur. systemd lit `.env` selon ses propres règles, et les versions plus anciennes (celle de RHEL 8, par exemple) suppriment une barre oblique inverse même entre guillemets simples : gardez le nom d'utilisateur et le mot de passe entre guillemets doubles, en écrivant chaque `\` comme `\\` et chaque `"` comme `\"`, la seule forme que toutes les versions lisent telle qu'écrite. Comme le collecteur fait confiance au magasin d'AC de la machine, vous pouvez garder la vérification TLS active : ajoutez le certificat racine de vCenter (les fichiers `.0` sous `certs/lin/` dans `https://<vcenter>/certs/download.zip`) à `/usr/local/share/ca-certificates/` avec un nom en `.crt` et exécutez `update-ca-certificates` sur Debian et Ubuntu, ou à `/etc/pki/ca-trust/source/anchors/` et exécutez `update-ca-trust` sur RHEL, puis redémarrez le service.
:::

:::details Aucun vCenter n'apparaît dans OneUptime
1. Lisez les journaux du collecteur : `docker logs oneuptime-vmware-agent`. Une erreur de connexion (`incorrect user name or password`, `InvalidLogin`) signifie des identifiants erronés, `x509: certificate signed by unknown authority` signifie que la vérification TLS est active face à un certificat auto-signé, `connection refused` ou `no such host` signifie un `VCENTER_ENDPOINT` erroné, et un `401` à l'export signifie une clé d'ingestion erronée.
2. Vérifiez que vCenter répond depuis le réseau de l'agent. L'image du collecteur n'a ni shell ni curl : interrogez donc depuis un conteneur de son réseau. `docker run --rm --network container:oneuptime-vmware-agent curlimages/curl -sk https://<vcenter-host>/sdk/vimServiceVersions.xml` doit afficher un document XML qui nomme `urn:vim25`.
3. Vérifiez que `VMWARE_VCENTER_NAME` est défini : le vCenter est retrouvé par son attribut de ressource `vmware.vcenter.name`.
4. Patientez un intervalle de collecte : rien n'est envoyé avant la fin du premier parcours complet de l'inventaire.
:::

:::details Le vCenter apparaît comme déconnecté
Un vCenter passe à l'état déconnecté quand OneUptime n'a rien reçu de lui pendant 15 minutes ; OneUptime vérifie toutes les 5 minutes, et le temps pendant lequel il ne recevait lui-même pas de données ne compte pas. Vérifiez que le collecteur tourne, que ses journaux ne montrent aucune erreur d'export et qu'une collecte se termine dans le délai `VCENTER_COLLECTION_INTERVAL` (voir l'entrée sur les grands inventaires ci-dessous). Le vCenter repasse à l'état connecté avec ses données suivantes. Un vCenter qu'une [sonde collecte](/docs/telemetry/vmware-agentless) moins souvent que toutes les 5 minutes ne passe à l'état déconnecté que lorsque deux collectes de suite manquent.
:::

:::details Erreurs x509 ou TLS
Les appliances vCenter présentent un certificat émis par leur propre VMCA, auquel aucune image Docker ne fait confiance. Définissez `VCENTER_INSECURE_SKIP_VERIFY=true` (le choix pratique sur un réseau d'administration privé), ou remplacez le certificat machine de vCenter par un certificat d'une AC à laquelle l'image du collecteur fait confiance. Ne pointez **pas** l'endpoint vers une URL `http://` : vCenter ne sert son API qu'en HTTPS.
:::

:::details vCenter refuse la connexion (401 ou InvalidLogin)
Utilisez le principal complet — `oneuptime@vsphere.local`, ou `DOMAIN\user` / `user@domain.example` pour une source d'identité Active Directory — et vérifiez comment le mot de passe est écrit dans `.env`. Docker Compose v2 développe les références `$VAR` dans les valeurs sans guillemets et entre guillemets doubles, et lit un espace suivi de `#` comme le début d'un commentaire : un mot de passe contenant `$`, `#`, des espaces ou des guillemets doit donc être entre guillemets simples — `VCENTER_PASSWORD='p@ss$word'` — ce qu'écrit justement `install.sh`. Un mot de passe qui contient lui-même un guillemet simple se met entre guillemets doubles, avec chaque `$` écrit `$$` et `"` / `\` échappés par une barre oblique inverse. Un compte verrouillé (trop de tentatives échouées) refuse aussi un mot de passe correct : vérifiez _Administration → Single Sign On → Users and Groups_.
:::

:::details Des hôtes apparaissent, mais aucune VM, aucun datastore ni cluster (NoPermission)
Le rôle Read-Only a été attribué sur l'objet vCenter sans **Propagate to children**, ou sur un objet plus restreint que la racine du vCenter. Les objets que l'utilisateur ne peut pas voir sont omis sans bruit. Corrigez la permission sur l'objet vCenter de premier niveau avec la propagation activée ; la collecte suivante remplit l'inventaire.
:::

:::details Toutes les VM apparaissent éteintes
L'état d'alimentation d'une VM est déduit des points de données `vcenter.vm.cpu.*` qui arrivent dans la même collecte que ses points de données mémoire et disque (voir [État d'alimentation des VM](#état-dalimentation-des-vm)). Si vous avez modifié `sending_queue.batch` et défini un `max_size` non nul, un grand inventaire est réparti sur plusieurs exports et les points de données CPU arrivent dans une autre requête que le reste : remettez les réglages de batch fournis.
:::

:::details Un hôte affiche Ne répond pas ou Aucune utilisation signalée
vCenter ne remonte aucune utilisation du CPU ni de la mémoire pour l'hôte : il n'est donc pas connecté à vCenter ou n'est pas en marche (voir [Ce que dit l'état d'un hôte](#ce-que-dit-létat-dun-hôte)). Pour **Ne répond pas**, vérifiez la gestion hors bande de l'hôte (iDRAC, iLO ou BMC) à la recherche d'une panne d'alimentation ou matérielle, et son réseau de gestion, puis si vSphere HA a redémarré ses VM. **Aucune utilisation signalée** signifie que son datacenter a perdu le contact avec un hôte et en a d'autres hors tension ou en veille, ou que ses comptages ne sont pas encore arrivés : la vue **Hosts and Clusters** de vCenter dit lequel de ces cas vaut pour cet hôte.
:::

:::details Grands inventaires : collectes lentes, erreurs vpxd.stats.maxQueryMetrics
Chaque collecte parcourt tout l'inventaire et fait une requête de performance par lot d'objets. Pour les vCenter qui comptent des milliers de VM :

- Passez `VCENTER_COLLECTION_INTERVAL` à `5m` ou `10m`. Une collecte qui dure plus longtemps que l'intervalle est sautée, pas superposée : un intervalle trop court ne laisse donc que des trous.
- Le récepteur demande jusqu'à `max_query_metrics: 256` entités par requête de performance. vCenter plafonne cela avec `vpxd.stats.maxQueryMetrics` (256 par défaut dans vCenter 7 et 8). Si un administrateur l'a abaissé, le collecteur journalise `The maximum number of performance metrics per query exceeded` : abaissez `max_query_metrics` dans `otel-collector-config.yaml` en conséquence, ou augmentez le réglage de vCenter sous _vCenter → Configure → Advanced Settings_.
- Surveillez la mémoire du collecteur : le `memory_limiter` fourni autorise 512 MiB. Si le journal indique que le limiteur supprime des données, augmentez `limit_mib` (et donnez plus de mémoire au conteneur).
:::

:::details Surveiller un hôte ESXi autonome (sans vCenter)
Pointez `VCENTER_ENDPOINT` vers l'hôte lui-même (`https://esxi01.example.com`), avec un utilisateur ESXi local doté du rôle Read-Only. Tout ce que sait un hôte est collecté : l'hôte, ses VM, ses datastores et ses pools de ressources. Un hôte autonome n'a ni objet datacenter ni objet cluster, si bien que ces pages restent vides, et il n'a pas d'API REST vCenter, si bien que le script de diagnostic indique que la vérification des identifiants n'est pas concluante (le journal du collecteur a la réponse dans ce cas).
:::

:::details Les métriques arrivent sous le mauvais vCenter
OneUptime enregistre un vCenter par son `vmware.vcenter.name`, que l'agent tire de `VMWARE_VCENTER_NAME`. Le modifier après les premières données crée un second vCenter au lieu de renommer le premier.
:::

:::details Envoyer des métriques sans l'agent
vSphere n'a pas de push OpenTelemetry propre : l'agent (ou tout OpenTelemetry Collector doté du récepteur `vcenter`) est donc le point d'entrée. Si vous exécutez déjà des collecteurs, ajoutez le récepteur `vcenter` à l'un d'eux au lieu d'exécuter cet agent : copiez le récepteur `vcenter` et le processeur `resource` du `otel-collector-config.yaml` fourni dans votre propre configuration. L'attribut de ressource `vmware.vcenter.name` est ce qui enregistre le vCenter dans OneUptime, et les suppressions de `service.name` / `service.instance.id` évitent que les données soient rangées sous un service : gardez les deux.
:::

## Étapes suivantes

:::cards
- [Surveillance VMware](/docs/monitor/vmware-monitor): Alerter sur les hôtes, les VM, les datastores, les clusters, les datacenters et vSAN.
- [VMware sans agent](/docs/telemetry/vmware-agentless): Laisser plutôt une sonde collecter le vCenter.
- [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents): Ce que l'agent IA VMware peut exécuter, et comment fonctionnent les corrections.
- [Collecteur OpenTelemetry sur l'hôte](/docs/telemetry/host-otel-collector): La vue système à l'intérieur des VM, ou de la machine de l'agent.
:::
