# Hôtes

Ajoutez une machine Linux, Windows ou macOS à OneUptime avec une seule commande. La commande installe l'OpenTelemetry Collector sur l'hôte, et OneUptime envoie au collecteur sa configuration et la tient à jour : aucun `config.yaml` à écrire, à copier sur chaque hôte ou à garder synchronisé. Pour changer ce que vos hôtes collectent, modifiez une seule fois une configuration du collecteur, et chaque hôte auquel elle s'applique reçoit le changement en moins de deux minutes.

:::cards
- [Ajouter un hôte](#ajouter-un-hôte): Une commande sous Linux, Windows ou macOS.
- [Voir quels hôtes requièrent attention](#voir-quels-hôtes-requièrent-attention): D'abord ce qui est en panne, puis la santé, le CPU, la mémoire et le disque de chaque hôte.
- [Changer ce que collectent les hôtes](#changer-ce-que-collectent-les-hôtes): Des configurations du collecteur par système et par étiquette, chaque version conservée.
- [Vérifier le collecteur d'un hôte](#vérifier-le-collecteur-dun-hôte): La configuration qu'il exécute, sa version, et pourquoi une configuration n'a pas démarré.
- [Ce qu'une configuration peut faire](#ce-quune-configuration-peut-faire): Lire l'hôte, et n'envoyer qu'à cette instance de OneUptime.
:::

## Fonctionnement

La commande installe deux programmes issus des versions publiées de l'OpenTelemetry Collector, chacun vérifié contre le SHA-256 que publie sa version : `otelcol-contrib`, le collecteur qui lit l'hôte, et `opampsupervisor`, qui exécute le collecteur et le maintient sur la configuration que OneUptime envoie via OpAMP, l'OpenTelemetry Agent Management Protocol. Les deux tournent en tant que service `oneuptime-collector`.

```mermaid title="Une commande, puis OneUptime garde l'hôte configuré"
flowchart TB
    command["La commande d'installation<br/>sur l'hôte"] --> supervisor["opampsupervisor"]
    supervisor -->|"demande sa configuration<br/>toutes les 2 minutes"| oneuptime["OneUptime"]
    oneuptime -->|"la configuration<br/>qu'exécute l'hôte"| supervisor
    supervisor --> collector["otelcol-contrib"]
    collector -->|"OTLP sur HTTPS"| oneuptime
```

Le superviseur demande à OneUptime la configuration de l'hôte environ toutes les 2 minutes, avec votre clé d'ingestion, et indique quelle configuration l'hôte exécute et si elle a démarré. L'hôte est enregistré dans **Hôtes** dès la première connexion du superviseur, sous le nom de sa machine, et ses pages se remplissent à mesure que ses métriques et ses logs arrivent.

Chaque hôte exécute une seule configuration, choisie dans cet ordre :

| L'hôte exécute | Quand |
| --- | --- |
| La configuration choisie pour lui sur sa page **Collecteur** | Quelqu'un en a choisi une. |
| La première des **Configurations du collecteur** qui s'applique à lui | Une configuration s'applique quand elle est pour le système de l'hôte et, si elle nomme des étiquettes, que l'hôte en porte une. |
| La configuration par défaut de OneUptime pour son système | Aucune configuration ne s'applique. |

La configuration par défaut de OneUptime lit le processeur, la mémoire, les disques, les systèmes de fichiers, le réseau et les processus sur tout système ; le journal et les unités systemd sous Linux, là où l'hôte en a ; les journaux d'événements System, Application et Security, les journaux Sysmon, Microsoft Defender et PowerShell là où l'hôte en a, et les services Windows sous Windows ; et les logs d'installation et Wi-Fi de `/var/log` sous macOS. Sur un contrôleur de domaine, elle lit aussi les journaux d'événements et les chiffres de l'annuaire. Elle laisse de côté les systèmes de fichiers pleins par conception, comme les paquets snap et le `/dev` de macOS, afin qu'ils ne maintiennent jamais le modèle High Filesystem Usage déclenché. Elle suit les versions de OneUptime, si bien qu'un hôte sur la configuration par défaut profite des améliorations que OneUptime y apporte.

## Avant de commencer

- Une clé d'ingestion. **Ajouter un hôte** en crée une pour vous, ou choisissez-en une créée sous **Paramètres du projet → Télémétrie & APM → Clés d'ingestion**.
- Des droits d'administrateur sur l'hôte : `sudo` sous Linux et macOS, PowerShell exécuté en tant qu'administrateur sous Windows.
- Linux avec systemd, Windows 10 ou Windows Server 2019 et versions ultérieures, ou macOS sur Apple Silicon ou Intel.
- Un accès HTTPS sortant de l'hôte vers votre URL OneUptime, direct ou via un proxy.

## Ajouter un hôte

:::steps
### Ouvrir Ajouter un hôte

Ouvrez **Produits → Infrastructure → Hôtes** et sélectionnez **Ajouter un hôte**. Choisissez ce qu'exécute l'hôte : Linux, Windows ou macOS. Les nœuds d'un cluster Kubernetes sont plutôt surveillés par le [Kubernetes Agent](/docs/telemetry/kubernetes-agent). Les bornes Android, terminaux de paiement et terminaux mobiles utilisent l'[Agent Android](/docs/telemetry/android-agent).

### Choisir une clé d'ingestion

Choisissez une clé, ou créez-en une depuis la boîte de dialogue. La commande ci-dessous la renseigne.

### Exécuter la commande sur l'hôte

Copiez la commande depuis la boîte de dialogue et exécutez-la sur l'hôte. Cela prend environ une minute. Voici les mêmes commandes, avec votre URL OneUptime et votre clé à la place des exemples :

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY
```
@tab Windows
```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; & ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Url 'https://oneuptime.com' -Key 'YOUR_INGESTION_KEY'
```
:::

Chaque instance de OneUptime sert ses propres programmes d'installation, si bien qu'une instance auto-hébergée fournit le programme d'installation de sa propre version : remplacez `https://oneuptime.com` par votre URL aux deux endroits.

### Attendre l'hôte

La dernière étape de la boîte de dialogue suit l'hôte : elle indique quand l'hôte se connecte et quand ses premières données arrivent, en général dans la minute, avec un lien vers l'hôte. Si le collecteur de l'hôte signale un problème, comme une configuration qui n'a pas démarré, l'étape dit lequel, avec un lien vers la page **Collecteur** de l'hôte. Si l'hôte ne s'est pas connecté ou n'a pas envoyé de données au bout de quelques minutes, l'étape indique quoi vérifier, avec la commande qui lit le log du collecteur sur l'hôte. Dans la liste, il apparaît en **Démarrage** jusqu'à l'arrivée de ses premières métriques, puis avec sa santé, **Sain** quand rien sur lui ne mérite un coup d'œil, et son collecteur **En cours d'exécution**. La page **Topologie** de l'hôte dessine sur une seule carte ce qui tourne dessus, ce qui l'appelle et ce qu'il appelle : voir [Topologie](/docs/telemetry/topology#ouvrir-la-carte-propre-à-une-ressource).
:::

## Ce qui compte comme hôte

La liste **Hôtes** répertorie les machines qui envoient leur propre télémétrie depuis un collecteur installé sur la machine. La télémétrie d'autres sources nomme aussi une machine dans `host.name`, sans jamais ajouter d'hôte :

- celle d'un hôte Docker ou Podman, qui porte `container.runtime` : elle figure sous **Docker** ou **Podman** ;
- celle d'un cluster, d'un nœud ou d'un pod Kubernetes, qui porte `k8s.cluster.name`, `k8s.node.name` ou `k8s.pod.name` : elle figure sous **Kubernetes** ;
- celle d'un conteneur lui-même, qui porte `container.id`, et celle d'une application, qui porte `telemetry.sdk.name` : elle figure sous le service de l'application.

Les versions précédentes ajoutaient certaines de ces machines comme hôtes : les hôtes Docker et Podman, les nœuds et les pods Kubernetes, et un hôte pour chaque pod d'une application qui exporte directement vers OneUptime, un de plus à chaque déploiement. La mise à niveau les a archivés, chacun avec une entrée dans son fil d'activité qui dit pourquoi. Elle a gardé chaque hôte que vous avez ajouté vous-même, chaque hôte dont OneUptime gère le collecteur et chaque hôte qui a envoyé les mesures propres à un hôte. Les hôtes archivés se trouvent sous **Avancé → Archivé** dans la liste **Hôtes**, où **Désarchiver** en ramène un.

## Voir quels hôtes requièrent attention

La liste **Hôtes** commence par **Attention requise** : chaque hôte en panne ou qui mérite un coup d'œil, le plus urgent d'abord, chacun avec la raison et une étape vers sa page. Un hôte qui ne remonte plus de données indique quand il l'a fait pour la dernière fois. Quand rien ne requiert attention, il n'y a pas de carte.

En dessous, le **Statut** de chaque hôte dit en un mot comment il va, avec la raison en dessous, et **CPU**, **Mémoire** et **Disque** montrent ce qu'il a remonté en dernier :

| Statut | Quand |
| --- | --- |
| **Sain** | Il remonte des données, et rien sur lui ne mérite un coup d'œil. |
| **Dégradé** | Quelque chose mérite un coup d'œil : un système de fichiers ou ses inodes pleins à plus de 85 %, la mémoire utilisée à plus de 90 %, le swap utilisé à plus de 80 %, une charge moyenne sur 15 minutes au-dessus du double de ses cœurs, une unité systemd en échec, ou une configuration de collecteur qui n'a pas démarré. |
| **Défaillant** | Quelque chose est critique : un système de fichiers ou ses inodes pleins à plus de 95 %, ou la mémoire utilisée à plus de 95 %. |
| **Ne remonte plus de données** | Rien n'est arrivé de lui depuis 15 minutes, ou deux relevés de suite manquent si une sonde le lit moins souvent que toutes les 5 minutes. Ses dernières mesures ne sont plus vraies : sa ligne n'affiche donc aucun chiffre et indique quand il a remonté des données pour la dernière fois. |
| **Démarrage** | Son collecteur s'est enregistré dans les dix dernières minutes, et ses premières métriques sont en route. Un hôte qui n'a rien envoyé passé ce délai affiche **Pas encore de données**. |
| **Remonte des données** | Il remonte des données, mais aucune des mesures que ces règles jugent, comme un hôte dont le collecteur a été configuré sans `hostmetrics`. |

Les mesures sont le dernier rapport de l'hôte, que OneUptime conserve sur l'hôte environ une fois par minute : la liste n'a donc pas de plage de temps à choisir. Une barre devient orange là où un hôte mérite un coup d'œil, et rouge là où il est critique. **CPU** est le temps occupé sur tous les cœurs et devient orange au-dessus de 90 %, jamais rouge : un CPU occupé, c'est un hôte au travail, et la charge moyenne dit quand le travail s'accumule. **Disque** est le système de fichiers le plus plein, avec son point de montage en dessous, comme `df` affiche son `Use%` : l'espace réservé à root n'est pas compté.

La **Vue d'ensemble** d'un hôte dit la même chose : sa santé à côté de l'état de son collecteur, depuis combien de temps il fonctionne, et **Attention requise** pour ses propres systèmes de fichiers, sa mémoire, son swap et sa charge, son collecteur et chaque unité systemd en échec, qui ouvre la page de cette unité. **Alertes d'hôte** liste les [alertes que OneUptime recommande](/docs/monitor/host-monitor#modèles-dalerte-prêts-à-lemploi) pour un hôte et celles qui surveillent celui-ci, et son bouton ouvre **Recommandations** avec les autres sélectionnées.

Le temps de fonctionnement d'un hôte vient de `system.uptime`, que le scraper `system` de la configuration par défaut de OneUptime envoie. Une configuration à vous a aussi besoin de ce scraper : voir [Collecteur OpenTelemetry pour hôte](/docs/telemetry/host-otel-collector).

## Étiqueter les hôtes

Ajoutez des étiquettes à la commande, et l'hôte les porte dès sa connexion :

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY --label env=production --label team=payments
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY --label env=production --label team=payments
```
@tab Windows
```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; & ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Url 'https://oneuptime.com' -Key 'YOUR_INGESTION_KEY' -Label 'env=production','team=payments'
```
:::

`env=production` devient l'étiquette `env:production`. Les étiquettes s'ajoutent, sans jamais être retirées : relancez la commande avec une autre étiquette et l'hôte porte les deux. Vous pouvez aussi étiqueter les hôtes dans la liste **Hôtes** ou avec les **Règles d'étiquettes**. Une configuration du collecteur qui nomme des étiquettes ne vaut que pour les hôtes qui en portent une, si bien que la même commande avec des étiquettes différentes donne à chaque groupe d'hôtes sa propre configuration.

## Changer ce que collectent les hôtes

:::steps
### Créer une configuration du collecteur

Ouvrez **Produits → Infrastructure → Hôtes → Configuration → Configurations du collecteur** et sélectionnez **Créer : Configuration du collecteur**. Donnez-lui un nom, le système des hôtes auxquels elle est destinée et, pour n'en atteindre que certains, leurs étiquettes. Sa configuration part de la configuration par défaut de OneUptime pour ce système.

### Modifier son config.yaml

Sur la page de la configuration, sélectionnez **Modifier la configuration**, changez le YAML et enregistrez. OneUptime le vérifie d'abord et refuse, en expliquant pourquoi, une configuration qu'il ne peut pas envoyer : voir [Ce qu'une configuration peut faire](#ce-quune-configuration-peut-faire). Dans une configuration Linux, gardez les `operators` du receiver `journald` : ils rangent chaque ligne du journal sous son unité systemd, et la page d'une unité en échec en tire pourquoi elle a échoué. Une configuration écrite sans eux peut les reprendre dans **Voir la configuration** de la configuration par défaut Linux.

### La voir arriver sur les hôtes

Chaque modification enregistrée est une nouvelle version, et les hôtes auxquels elle s'applique la reçoivent en moins de deux minutes. L'onglet **Hôtes** de la configuration montre chaque hôte, l'état de son collecteur et la version qu'il exécute.
:::

Un hôte exécute la première configuration de la liste qui s'applique à lui : faites glisser les lignes dans **Configurations du collecteur** pour changer l'ordre. Placez en premier les configurations les plus ciblées, comme une pour les serveurs web en `env:production`, et les plus larges, comme une pour tous les hôtes Linux, après elles. Chaque ligne indique combien d'hôtes exécutent la configuration, et sur combien elle a échoué. La carte **Configurations par défaut de OneUptime** sous la liste montre ce qu'exécute un hôte quand aucune configuration ne s'applique, et combien d'hôtes l'exécutent. Pour le changer pour un système, sélectionnez **Voir la configuration** sur sa configuration par défaut, puis **Créer une configuration à partir de celle-ci**.

La configuration par défaut de OneUptime pour Windows ne lit du journal d'événements Security que les événements que lit [Événements de sécurité](/docs/telemetry/security-events) : les connexions et les déconnexions, les processus lancés, les modifications des comptes, des groupes, des services, des tâches planifiées et de la stratégie d'audit, et l'effacement du journal. D'un contrôleur de domaine, elle lit aussi les modifications des stratégies de groupe, des relations d'approbation et de la stratégie de mot de passe, les copies des hachages de mots de passe du domaine et les tickets Kerberos en RC4, qui peuvent être cassés. Les ouvertures de session réseau et de service et tous les autres tickets Kerberos, l'essentiel du journal d'un contrôleur de domaine ou d'un serveur de fichiers, restent sur l'hôte. Pour envoyer tout le journal, créez une configuration à partir de celle par défaut pour Windows et, dans son récepteur `windows_event_log/security`, mettez `channel: Security` à la place de la `query` et des `operators` : le récepteur accepte un canal ou une requête, pas les deux.

D'un contrôleur de domaine, la configuration par défaut de OneUptime pour Windows envoie aussi les erreurs et les avertissements des journaux d'événements Directory Service, DFS Replication et DNS Server, chacun avec son journal et son identifiant d'événement dans les attributs `winlog.channel` et `winlog.event_id`, et cinq chiffres de l'annuaire : les sessions LDAP, les liaisons et les recherches par seconde, la durée de la dernière liaison réussie et les opérations de réplication en attente. Les autres hôtes Windows envoient ceux des trois journaux qu'ils ont, comme celui d'un serveur DNS. Un hôte qui n'en a aucun n'envoie rien de plus, et le journal de son collecteur nomme au démarrage ceux qui manquent. Votre propre configuration du collecteur reste telle quelle : pour les y ajouter, copiez les quatre récepteurs depuis **Voir la configuration** de la configuration par défaut Windows et nommez-les dans les pipelines de la configuration. Le guide [Active Directory](/docs/telemetry/active-directory) en fait un tableau de bord, des alertes et des règles de sécurité.

### Versions et retour en arrière

L'onglet **Versions** d'une configuration conserve chaque modification enregistrée, la plus récente en premier, avec qui l'a enregistrée et quand. Sélectionnez **Voir** pour lire une version, et **Rétablir** pour l'envoyer de nouveau aux hôtes : elle est enregistrée comme une nouvelle version qui indique laquelle elle a rétablie, si bien que la liste dit toujours ce que chaque hôte a reçu.

### Choisir une configuration pour un seul hôte

Sur la page **Collecteur** d'un hôte, sélectionnez **Changer de configuration** et choisissez une configuration pour cet hôte seulement. Les configurations proposées sont celles du système de l'hôte et celles de tout système. Choisissez Automatique pour rendre l'hôte à la liste. Un hôte dont la configuration choisie est supprimée revient de lui-même à la liste.

### Quand une configuration ne démarre pas

Le superviseur vérifie une nouvelle configuration avec le collecteur avant d'y passer, et revient à la dernière configuration qui fonctionnait quand une configuration ne démarre pas. L'hôte continue d'envoyer pendant tout ce temps. Sa page **Collecteur** affiche **Échec de la configuration** avec la raison donnée par le collecteur, comme un fichier de log que le collecteur n'a pas le droit de lire, et OneUptime ne renvoie pas cette configuration à l'hôte tant qu'elle ne change pas. Une fois la cause corrigée sur l'hôte, sélectionnez **Réessayer** pour l'envoyer une fois de plus.

## Ce qu'une configuration peut faire

Une configuration envoyée par OneUptime s'exécute sur chaque hôte auquel elle s'applique, si bien que OneUptime la vérifie à chaque enregistrement et refuse celle qui enfreint une règle :

| Règle | Pourquoi |
| --- | --- |
| Uniquement les receivers, processors, exporters, extensions et connectors de la liste de OneUptime | Elle lit l'hôte et les services qui s'y trouvent. Un composant qui exécute des programmes ou lit des identifiants de cloud ou de cluster n'est pas sur la liste. |
| Les données ne quittent l'hôte que par l'exporter `otlp_http`, vers `${env:ONEUPTIME_URL}/otlp` avec l'en-tête `x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}` | Chaque hôte envoie à cette instance de OneUptime, avec la clé utilisée pour l'installer. Aucune configuration ne contient de clé. |
| `${env:NAME}` est le seul `${...}` qu'elle peut utiliser | Un `${file:...}` ou `${https:...}` serait lu sur chaque hôte et pourrait être transmis. |
| Aucun paramètre qui exécute un programme ou envoie un fichier qu'il lit, comme `journalctl_path` de journald | Une configuration ne peut pas aller plus loin que lire l'hôte. |

Une configuration peut malgré tout être impossible à exécuter sur un hôte, comme un receiver pour un autre système ou un fichier de log qui n'y existe pas. Le collecteur de chaque hôte le vérifie avant de changer, comme l'explique [Quand une configuration ne démarre pas](#quand-une-configuration-ne-démarre-pas).

## Vérifier le collecteur d'un hôte

Ouvrez l'hôte et sa page **Collecteur**. Elle montre où en est le collecteur, la configuration qu'il exécute et **Pourquoi cette configuration**, la version qu'il exécute, son **Dernier rapport** et sa **Version du collecteur**. Sous **Sur l'hôte** figurent les commandes pour le vérifier depuis un shell sur l'hôte : si son service tourne, son log, et un redémarrage.

:::tabs
@tab Linux
```bash
sudo systemctl status oneuptime-collector
sudo journalctl -u oneuptime-collector -n 50
sudo systemctl restart oneuptime-collector
```
@tab macOS
```bash
sudo launchctl print system/com.oneuptime.collector
sudo tail -n 50 /usr/local/oneuptime-collector/log/collector.log
sudo launchctl kickstart -k system/com.oneuptime.collector
```
@tab Windows
```powershell
Get-Service oneuptime-collector
Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'oneuptime-collector' } -MaxEvents 50 | Format-List TimeCreated, Message
Restart-Service oneuptime-collector
```
:::

Sous Linux, le collecteur s'exécute en tant qu'utilisateur non privilégié `oneuptime-collector`, dans les groupes `systemd-journal` et `adm` pour pouvoir lire le journal et les logs de `/var/log`. Sous macOS, il s'exécute en tant que root, comme les démons launchd, et sous Windows en tant que LocalSystem, pour pouvoir lire chaque journal d'événements et chaque service Windows.

## Hôtes configurés manuellement

Un hôte dont vous avez installé le collecteur vous-même, avec le guide [OpenTelemetry Collector pour hôtes](/docs/telemetry/host-otel-collector), continue d'envoyer comme avant, et OneUptime ne lui envoie pas de configuration. Pour le transférer, ouvrez la page **Collecteur** de l'hôte : sa commande ajoute `--replace-existing`, qui arrête et désactive le collecteur installé manuellement (le service `otelcol-contrib`), pour que l'hôte n'envoie pas tout en double. L'hôte garde son nom, son historique et ses étiquettes.

## Options d'installation

Relancez la commande pour changer l'une de ces options, ou pour passer à une version plus récente : elle remplace ce qu'elle a installé et garde l'hôte tel qu'il est dans OneUptime.

| Linux et macOS | Windows | Effet |
| --- | --- | --- |
| `--url URL` | `-Url URL` | Où se trouve OneUptime. |
| `--key KEY` | `-Key KEY` | Une clé d'ingestion de télémétrie de votre projet. |
| `--host-name NAME` | `-HostName NAME` | L'hôte que la machine est dans OneUptime, désigné par son **Nom d'hôte (host.name)**, quel que soit le nom que la machine se donne. La commande de la page **Collecteur** d'un hôte la contient. |
| `--label KEY=VALUE` | `-Label KEY=VALUE` | Étiquette l'hôte. Répétez-la pour d'autres étiquettes ; sous Windows, listez-les séparées par des virgules. |
| `--env NAME=VALUE` | `-EnvVar NAME=VALUE` | Donne au collecteur une variable d'environnement, pour les configurations qui lisent `${env:NAME}`. |
| `--version VERSION` | `-Version VERSION` | La version du collecteur à installer, 0.167.0 par défaut. |
| `--download-url URL` | `-DownloadUrl URL` | Télécharge les versions depuis un miroir qui reprend l'arborescence de GitHub. |
| `--proxy URL` | `-Proxy URL` | Fait passer les téléchargements et tout le trafic du collecteur par un proxy HTTP. |
| `--memory-limit MIB` | `-MemoryLimit MIB` | La mémoire maximale que le collecteur peut utiliser, en Mio : 1024 par défaut, au moins 512, ou 0 pour aucune limite. Sous Linux, le collecteur est redémarré s'il en utilise davantage. |
| `--replace-existing` | `-ReplaceExisting` | Arrête et désactive un collecteur installé manuellement. |
| `--uninstall` | `-Uninstall` | Retire le collecteur et tout ce que la commande a installé. |

## Désinstaller

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --uninstall
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --uninstall
```
@tab Windows
```powershell
& ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Uninstall
```
:::

L'hôte reste dans OneUptime avec son historique : archivez-le ou supprimez-le dans la liste **Hôtes**.

## Dépannage

:::details La commande indique que OneUptime a refusé la clé
HTTP `401` : la clé est erronée, a expiré ou a été supprimée. HTTP `422` : elle est désactivée, c'est une clé de navigateur, ou elle est rattachée à un seul service. Choisissez une clé serveur active dans **Ajouter un hôte** et relancez la commande : elle remplace la clé sur l'hôte.
:::

:::details La commande indique que OneUptime est introuvable
HTTP `404` : l'adresse à laquelle le collecteur demande sa configuration, votre URL OneUptime suivie de `/telemetry/opamp/v1`, n'atteint pas OneUptime. Vérifiez que `--url` (`-Url` sous Windows) est l'adresse à laquelle vous ouvrez OneUptime, sans rien après. Si votre propre proxy ou répartiteur de charge se trouve devant OneUptime, faites-lui envoyer `/telemetry/opamp/v1` à OneUptime, comme il envoie `/otlp`. Le collecteur continue de demander toutes les 30 secondes : l'hôte se connecte dès que l'adresse fonctionne.
:::

:::details L'hôte n'apparaît pas
Vérifiez que l'hôte peut joindre votre URL OneUptime en HTTPS, puis lisez le log du collecteur avec la commande de son système dans [Vérifier le collecteur d'un hôte](#vérifier-le-collecteur-dun-hôte).
:::

:::details L'hôte se connecte, mais aucune donnée n'arrive
Le collecteur se connecte à votre URL OneUptime suivie de `/telemetry/opamp/v1`, mais envoie ses données à votre URL OneUptime suivie de `/otlp`. Si un proxy, un pare-feu ou un répartiteur de charge se trouve entre l'hôte et OneUptime, il doit aussi laisser passer `/otlp`. Le log du collecteur indique ce qu'il n'a pas pu envoyer : voir [Vérifier le collecteur d'un hôte](#vérifier-le-collecteur-dun-hôte).
:::

:::details L'hôte indique que sa configuration a échoué
Sa page **Collecteur** montre pourquoi la configuration n'a pas démarré. L'hôte continue d'exécuter la dernière configuration qui fonctionnait, et reçoit de nouveau celle qui a échoué quand la configuration change ou quand vous sélectionnez **Réessayer**.
:::

:::details L'hôte affiche « Ne remonte plus de données »
OneUptime n'a pas eu de nouvelles du superviseur de l'hôte depuis plus de 15 minutes. Vérifiez que le service `oneuptime-collector` tourne et que l'hôte peut toujours joindre OneUptime.
:::

:::details Le CPU, la mémoire ou le disque d'un hôte affiche un tiret
OneUptime préfère n'afficher aucun chiffre plutôt qu'un ancien : l'hôte est à l'état **Ne remonte plus de données**, ou son collecteur n'envoie pas de `hostmetrics`. Un collecteur que vous avez configuré vous-même a besoin du receiver `hostmetrics` avec ses scrapers `cpu`, `memory` et `filesystem`, comme dans [Collecteur OpenTelemetry pour hôte](/docs/telemetry/host-otel-collector).
:::

## Étapes suivantes

:::cards
- [Hôtes sans agent](/docs/telemetry/hosts-agentless): Surveiller des hôtes Linux, Windows, SNMP ou BMC bare-metal depuis une sonde sans installer d'agent.
- [OpenTelemetry Collector pour hôtes](/docs/telemetry/host-otel-collector): Installer le collecteur et écrire sa configuration vous-même à la place.
- [Moniteur d'hôte](/docs/monitor/host-monitor): Être alerté sur ce que remontent vos hôtes.
- [Clés d'ingestion](/docs/telemetry/ingestion-keys): Créer, restreindre et renouveler les clés avec lesquelles les hôtes envoient.
- [Kubernetes Agent](/docs/telemetry/kubernetes-agent): Surveiller les nœuds et les workloads d'un cluster.
- [Agent Android](/docs/telemetry/android-agent): Surveiller les bornes Android, terminaux de paiement et terminaux mobiles via votre gestionnaire d'appareils.
:::
