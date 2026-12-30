# Architecture

Une installation auto-hébergée de OneUptime tient en quelques conteneurs : un ingress par lequel entre chaque requête, une image d'application qui fait le travail, des sondes qui exécutent les vérifications de vos moniteurs, et les magasins de données. Cette page montre comment ils s'assemblent, ce que fait chacun et quelles connexions traversent votre réseau.

```mermaid title="Une installation auto-hébergée de OneUptime"
flowchart TB
    People["Personnes et<br/>navigateurs"]
    Senders["Émetteurs de<br/>télémétrie :<br/>OpenTelemetry,<br/>Fluent Bit,<br/>syslog, agents"]
    Targets["Ce que vous<br/>surveillez :<br/>interne et public"]
    subgraph Install["Votre réseau"]
        direction TB
        Ingress["Ingress<br/>(Nginx, TLS)"]
        App["Application<br/>tableaux de bord,<br/>pages de statut,<br/>API, ingestion,<br/>tâches en arrière-plan"]
        Runner["Agent Runbook global"]
        Probe["Sondes"]
        subgraph Data["Magasins de données"]
            direction LR
            Postgres[("PostgreSQL<br/>configuration,<br/>état et files")]
            ClickHouse[("ClickHouse<br/>logs, métriques,<br/>traces")]
            Valkey[("Valkey<br/>(facultatif)<br/>cache, compteurs<br/>et verrous")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"prendre<br/>les tâches,<br/>envoyer les<br/>résultats"| App
    Probe -->|"récupérer<br/>le travail,<br/>envoyer les<br/>résultats"| App
    Probe -->|"HTTP, TCP, ping,<br/>DNS, SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## Ce que cela montre

- Les personnes accèdent à OneUptime par l'**ingress**, qui termine TLS et achemine chaque requête vers l'application : le Dashboard, les pages de statut, l'API et chaque point d'ingestion vers lequel la télémétrie est envoyée.
- L'**application** conserve son état et les files d'attente de ses tâches en arrière-plan dans PostgreSQL, et la télémétrie dans ClickHouse. Son cache, ses compteurs et ses verrous sont dans Valkey (le fork sous licence BSD de Redis 7.2) là où il y en a un, qui transmet alors aussi les mises à jour en direct. Le chart Helm en exécute un. Docker Compose ne le fait que si vous l'activez, et sinon l'application les garde elle-même.
- Les **sondes** peuvent s'exécuter dans votre cluster (recommandé) et/ou ailleurs sur votre réseau. Elles peuvent surveiller :
  - Les services internes/privés derrière votre pare-feu.
  - Les ressources externes/publiques sur Internet.
- Les résultats des sondes sont envoyés à l'application, mis en file d'attente dans PostgreSQL, puis traités par les tâches en arrière-plan vers vos magasins de données. Une sonde située ailleurs sur votre réseau joint l'application par l'ingress, à votre URL OneUptime.
- La télémétrie (métriques, traces, logs et plus) est ingérée par la même application et stockée dans ClickHouse.

> [!NOTE]
> Si vous utilisez un PostgreSQL, un Valkey (ou Redis) ou un ClickHouse externe au lieu de ceux fournis, l'application se connecte à vos points de terminaison externes à la place. Le flux logique reste le même.

## Les composants

| Composant | Service Docker Compose | Chart Helm | Ce qu'il fait |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Termine TLS, sert votre nom d'hôte et les domaines de vos pages de statut, et achemine chaque requête vers l'application. |
| Application | `app` | `app` | Le Dashboard, les pages de statut, les points d'API et d'ingestion et, à moins que vous ne les sépariez, les tâches en arrière-plan. |
| Worker | Fait partie de `app` | `worker` (désactivé par défaut) | Les tâches en arrière-plan, dans leurs propres pods, pour que le traitement lourd des files d'attente ne concurrence jamais les requêtes d'API. |
| Critical worker | Fait partie de `app` | `criticalWorker` (activé à partir du profil d'échelle medium) | Les alertes et escalades d'astreinte, les résultats des sondes, les évaluations des moniteurs de télémétrie et les suites des nouveaux incidents, dans leurs propres pods, pour qu'un afflux de télémétrie ne puisse pas les ralentir. |
| Telemetry writer | Fait partie de `app` | `telemetryWriter` (désactivé par défaut) | Un niveau de taille fixe qui effectue chaque insertion ClickHouse, pour que les insertions restent bornées quel que soit le nombre de workers. |
| Sonde | `probe-1` | `probes` | Exécute les vérifications des moniteurs et renvoie les résultats. Chaque sonde fournie est une sonde globale que tous les projets peuvent utiliser. |
| Browser runner | `browser-runner` | `browserRunner` de chaque entrée de `probes` | Les navigateurs dans lesquels une sonde exécute ses moniteurs synthétiques, à côté de la sonde. Seule cette sonde peut les joindre. |
| Agent Runbook global | `global-runner` | `globalRunner` | Un [agent Runbook global](/docs/runbooks/agents#agents-runbook-globaux) : il exécute les étapes JavaScript de chaque projet qui ne choisit pas de Runner à lui, chacune dans un bac à sable qui n'atteint qu'internet, et les corrections de code de OneUptime AI dans chaque dépôt de code qui n'en choisit aucun. Il détient sa propre clé et rien d'autre du serveur. Les étapes Bash, SSH et kubectl s'exécutent sur les [Runners](/docs/runbooks/agents) que vous installez là où elles doivent s'exécuter. |
| PostgreSQL | `postgres` | `postgresql`, ou `postgresOperator.cnpg` | Les projets, moniteurs, incidents, utilisateurs et tous les autres paramètres et états. Les files des tâches en arrière-plan. |
| ClickHouse | `clickhouse` | `clickhouse`, ou `clickhouseOperator.altinity` | Les logs, métriques, traces, exceptions, profils et logs de moniteurs. |
| Valkey | `valkey` | `valkey`, désactivé par défaut | Le cache, les compteurs, les verrous et l'état de courte durée, comme les accusés de push en attente, là où il y en a un. Plus d'un réplica de l'application en a besoin. |
| ClamAV | `clamav` | `clamav` (désactivé par défaut) | Analyse les fichiers que les gens envoient à la recherche de logiciels malveillants avant leur enregistrement. Ne tourne que si vous l'activez : `COMPOSE_PROFILES=clamav` avec Docker Compose, `clamav.enabled` avec Helm. |
| SIP Voice Gateway | `sip-voice-gateway` | `sipVoiceGateway` (désactivé par défaut) | Passe les appels téléphoniques de OneUptime par votre propre système téléphonique SIP, avec une voix générée sur le serveur, pour une installation qui ne peut joindre aucun fournisseur de téléphonie (voir [SMS et appels en réseau isolé](/docs/self-hosted/air-gapped-sms-and-calls)). Ne tourne que si vous l'activez : `COMPOSE_PROFILES=sip-voice-gateway` avec Docker Compose, `sipVoiceGateway.enabled` avec Helm. |

Tous les rôles de l'application utilisent la même image : Docker Compose les exécute dans un seul conteneur `app`, et le chart Helm peut exécuter le worker et le telemetry writer dans leurs propres déploiements. Pour dimensionner chaque niveau, consultez [Dimensionnement et planification de capacité](/docs/installation/sizing).

## Les tâches en arrière-plan

La plupart de ce que OneUptime fait de lui-même s'exécute en tâches en arrière-plan, par des files d'attente dans PostgreSQL : les alertes et escalades d'astreinte, les vérifications de heartbeat, les notifications aux abonnés, les résultats des sondes, les flux de travail, les runbooks, et les alertes que OneUptime envoie à ses administrateurs principaux sur lui-même.

Un serveur traite les files d'attente, sauf s'il s'exécute avec `DISABLE_QUEUE_WORKERS=true` :

- **Docker Compose :** le conteneur `app` les traite. Avec le profil `worker` de `docker-compose.scale.yml`, définissez `DISABLE_QUEUE_WORKERS=true`, et les conteneurs `worker` les traitent à sa place.
- **Kubernetes :** les pods `app` les traitent. Avec `worker.enabled`, le chart définit `DISABLE_QUEUE_WORKERS=true` sur les pods `app`, et les pods `<release>-worker` les traitent à leur place.

`WORKER_QUEUES` nomme les files d'attente dont un serveur prend les tâches, pour que les tâches qui alertent les gens s'exécutent à part de la masse de la télémétrie. À partir du profil d'échelle medium, le chart exécute des pods `<release>-critical-worker`, qui prennent seuls les alertes et escalades d'astreinte, les résultats des sondes, les évaluations des moniteurs de télémétrie et les suites des nouveaux incidents (`WORKER_QUEUES=critical`), et les pods `app` et `worker` leur laissent ces files (`WORKER_QUEUES=-critical`) : un afflux de télémétrie ne peut alors pas ralentir les alertes. Avec Docker Compose, le profil `critical-worker` de `docker-compose.scale.yml` fait de même.

Sur l'édition Enterprise, **Admin Dashboard > Santé OneUptime > Files d'attente en arrière-plan** indique combien de workers prennent les tâches de chaque file, et la version que chacun exécute.

### Quand aucun serveur ne traite les files d'attente

Quand aucun serveur ne prend les tâches d'une file, ses tâches attendent et aucune ne s'exécute, et pourtant la file a l'air calme : de chaque tâche planifiée, une seule exécution y attend, la prochaine, si bien que presque rien ne compte comme en attente. Le haut de **Santé OneUptime**, `npm run doctor` et `HelmChart/Public/diagnose.sh` nomment ces files, comme un point à corriger quand les alertes d'astreinte ou les notifications en font partie. Ils indiquent aussi quand les tâches planifiées d'une file ont plus de cinq minutes de retard alors qu'un worker est connecté, et quand les propres vérifications de OneUptime, qui envoient aux administrateurs principaux leurs alertes et leurs e-mails de capacité, ne se sont pas exécutées depuis 15 minutes.

Pour qu'un serveur traite de nouveau les files d'attente :

- **Docker Compose :** définissez `DISABLE_QUEUE_WORKERS=false` dans `config.env`, pour que le conteneur `app` les traite. Ou gardez les conteneurs `worker` : mettez `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` et `COMPOSE_PROFILES=worker` dans `config.env`, pour que `npm start` et `npm run update` les conservent. Exécutez ensuite `npm start`. Si les conteneurs `worker` tournent, lisez leur journal avec `npm run logs -- worker`.
- **Kubernetes :** voyez pourquoi les pods worker ne prennent aucune tâche :

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  Les pods qui redémarrent sans cesse manquent souvent de mémoire : augmentez `worker.resources`, puis exécutez `helm upgrade`.

Quand les files sont celles que `WORKER_QUEUES=-critical` laisse aux workers critiques (`WorkerCritical`, `MonitorIngest`, `TelemetryMonitorEvaluation` et `RecordCreatedFollowUp`), la correction nomme plutôt les workers critiques. Avec Docker Compose, vérifiez que `COMPOSE_PROFILES` nomme `critical-worker`, exécutez `npm start`, et lisez leur journal avec `npm run logs -- critical-worker` : les tâches de ces files y disent pourquoi elles échouent. Sur Kubernetes, voyez de la même façon pourquoi les pods `<release>-critical-worker` ne prennent aucune tâche, et dans leur journal pourquoi les tâches de ces files échouent ; augmentez `criticalWorker.resources` pour des pods qui redémarrent sans cesse. Quand les workers critiques prennent du retard, Santé OneUptime nomme `CRITICAL_WORKER_REPLICAS` avec Docker Compose, et `criticalWorker.keda.maxReplicas` ou `criticalWorker.replicaCount` sur Kubernetes.

OneUptime compte les workers dans PostgreSQL, où chacun signale toutes les 30 secondes qu'il prend les tâches d'une file. Quand cela ne peut pas être lu, OneUptime le dit plutôt que de déclarer les files en bonne santé : le haut de **Santé OneUptime**, `npm run doctor` et `HelmChart/Public/diagnose.sh` nomment **Workers des files d'attente** comme une vérification qui n'a pas pu s'exécuter, et la page Files d'attente en arrière-plan affiche leurs workers comme inconnus.

### Quand une tâche planifiée s'arrête ou échoue sans cesse

OneUptime exécute quelque 240 tâches planifiées sur ces files : escalades d'astreinte, vérifications de heartbeat, rétention, renouvellement des certificats et, sur l'édition Enterprise, sauvegardes. Chaque exécution enregistre dans PostgreSQL quand elle a commencé, combien de temps elle a duré et comment elle s'est terminée, que vous envoyiez ou non la propre télémétrie de OneUptime quelque part. **Admin Dashboard > Santé OneUptime > Tâches planifiées** liste chaque tâche, sur chaque édition, avec sa planification, sa dernière exécution, la façon dont elle s'est terminée, et combien d'exécutions d'affilée ont échoué.

Le haut de **Santé OneUptime**, `npm run doctor` et `HelmChart/Public/diagnose.sh` nomment :

- une tâche qui n'a pas démarré depuis trois de ses intervalles : sa prochaine exécution n'a peut-être pas été mise en file. Une tâche d'une file qu'aucun serveur ne traite est laissée au constat de cette file, plus haut.
- une tâche dont les trois dernières exécutions ont échoué ou dépassé leur temps, avec sa dernière erreur. Une exécution qui échoue n'est pas relancée : la prochaine exécution planifiée de la tâche sert de nouvelle tentative.
- une tâche dont les trois dernières exécutions ont été sautées parce que l'exécution précédente était encore en cours : une exécution dure plus longtemps que ne le permet la planification de la tâche, si bien que la tâche s'exécute moins souvent que ne le dit sa planification.

Une tâche qui n'a pas démarré, ou qui échoue sans cesse, est un point à corriger quand c'est une tâche d'astreinte, d'escalade ou de heartbeat, et mérite un coup d'œil sinon. Une tâche sautée mérite un coup d'œil. Une tâche que son répartiteur n'exécute que quand il a du travail, comme une tâche de notification des propriétaires, n'est jamais signalée comme ne s'exécutant pas : c'est son répartiteur qui l'est. Sur une nouvelle installation, une tâche sans exécution enregistrée n'est pas nommée avant que trois de ses intervalles ne soient passés.

Une tâche qui s'est arrêtée s'exécute de nouveau dès que sa prochaine exécution est mise en file : chaque serveur qui traite les files y met, à son démarrage, la prochaine exécution de chaque tâche, et y remet une exécution disparue dans les secondes qui suivent son heure. Il journalise chaque exécution qu'il n'a pas pu mettre en file comme une erreur, avec `Could not queue the run of`. Pour voir pourquoi une tâche échoue, lisez le journal de ces serveurs pour le nom de la tâche :

- **Docker Compose :** `npm run logs -- app`, ou `npm run logs -- worker` quand les conteneurs `worker` traitent les files.
- **Kubernetes :** `kubectl logs deploy/<release>-app`, ou `kubectl logs deploy/<release>-worker` quand `worker.enabled` est défini.

### Quand des tâches en arrière-plan échouent sans cesse

Chaque tâche en arrière-plan qui échoue définitivement, après sa dernière tentative, est conservée dans PostgreSQL par sa file, avec ses données, sa dernière erreur et les dernières lignes qu'elle a journalisées, toutes deux sans les secrets. Une file conserve ses 100 dernières tâches en échec, `MonitorIngest` et `TelemetryMonitorEvaluation` leurs 50 dernières, et le journal d'audit davantage, comme indiqué plus bas. Une exécution qui s'arrête à sa limite de temps et rend la main dans son délai de grâce n'est pas un échec.

**Admin Dashboard > Santé OneUptime > Files d'attente en arrière-plan** liste, sur chaque édition, les tâches en arrière-plan qui ont échoué au cours de la dernière heure : combien de fois chacune a échoué au cours des 15 dernières minutes et de l'heure, quand elle a échoué pour la première et la dernière fois, et pourquoi elle a échoué la dernière fois. Seules comptent les tâches en échec que la file conserve. Quand 10 tâches ou plus d'une même file ont échoué au cours des 15 dernières minutes, le haut de **Santé OneUptime**, `npm run doctor` et `HelmChart/Public/diagnose.sh` nomment cette file, la tâche qui a échoué en dernier et son erreur, comme méritant un coup d'œil. Sur l'édition Enterprise, **Admin Dashboard > Santé OneUptime > Files d'attente en arrière-plan** montre cette file en échec, et une file avec moins d'échecs au cours de la dernière heure avec leur nombre. Les tâches en échec qu'une file conserve, aussi anciennes soient-elles, ne la font plus passer au rouge.

Pour voir pourquoi les tâches échouent, lisez l'erreur qu'affiche la liste, puis le journal des serveurs qui traitent les files, avec les commandes ci-dessus : chaque échec est journalisé comme `Queue job failed`, avec le nom de la tâche. Corrigez ce que nomme l'erreur, souvent un serveur de messagerie, un webhook ou un autre service qui refuse OneUptime. Une fois que les tâches cessent d'échouer, les comptes baissent à mesure que l'heure passe.

Une fois le problème corrigé, relancez les tâches en échec. Chaque tâche de la liste a **Réessayer**, qui exécute une fois de plus chacune de ses tâches en échec, et **Abandonner**, qui les supprime avec leurs données une fois que vous avez confirmé. Les deux agissent sur toutes ses tâches en échec que la file conserve, aussi anciennes soient-elles. Sur l'édition Enterprise, **Voir les échecs** à côté d'une file sur **Files d'attente en arrière-plan** affiche ses tâches en échec, avec **Tout réessayer** et **Tout abandonner**. Seul un administrateur principal peut les utiliser, et **Admin Dashboard > Santé OneUptime > Journal de santé** enregistre chaque utilisation : qui, quelle file et quelle tâche, et combien de tâches. Vous n'avez plus besoin du tableau de bord des files (`ENABLE_QUEUE_DASHBOARD`) pour cela.

### Quand des entrées du journal d'audit n'ont pas pu être stockées

Un worker stocke chaque entrée du journal d'audit dans ClickHouse. Quand ClickHouse refuse l'insertion, la tâche qui contient l'entrée est retentée pendant environ un jour. Une tâche qui échoue encore est conservée avec les tâches en échec du journal d'audit, les 10 000 plus récentes, aussi anciennes soient-elles : les redémarrages, les déploiements et les nouveaux workers ne les suppriment plus. Ses entrées ne sont stockées nulle part ailleurs.

Tant que le journal d'audit en conserve, le haut de **Santé OneUptime** et `npm run doctor` le signalent, avec au moins combien d'entrées : chaque tâche contient une entrée ou plus. Une fois que ClickHouse accepte de nouveau les insertions, par exemple une fois que son disque a de la place, choisissez **Réessayer** sous ce constat sur la première page de **Santé OneUptime**. Chaque tâche s'exécute une fois de plus, et ses entrées apparaissent dans le journal d'audit une fois qu'un worker les a stockées, datées du moment où elles sont stockées. Sur l'édition Enterprise, **Tout réessayer** dans les échecs de la file `AuditLogWrite` sur **Files d'attente en arrière-plan** fait de même. **Abandonner** supprime les entrées définitivement. Seul un administrateur principal peut faire l'un ou l'autre, et **Admin Dashboard > Santé OneUptime > Journal de santé** enregistre chaque utilisation.

### Quand un processus redémarre sans cesse

Chaque processus serveur de OneUptime (l'application, et le worker, l'ingestion et le telemetry writer là où ils s'exécutent à part) rend compte à Valkey toutes les 10 secondes : sa version, sa mémoire, et combien de temps sa boucle d'événements a été bloquée. **Admin Dashboard > Santé OneUptime > Processus** les liste, sur chaque édition, avec la façon dont s'est terminée chaque exécution des dernières 24 heures : arrêtée, terminée sans arrêt propre, plantée, ou démarrage en échec avec la première ligne de son erreur. Un démarrage en échec reste listé pendant un jour : vous pouvez donc encore lire pourquoi après l'avoir corrigé.

Le haut de **Santé OneUptime**, `npm run doctor` et `HelmChart/Public/diagnose.sh` signalent quand :

- un conteneur ou un pod a redémarré 3 fois ou plus en une heure après des exécutions qui se sont terminées sans arrêt propre, ont planté ou n'ont pas démarré. À partir de 10 fois, c'est un point à corriger. Une mise à niveau progressive, un scale-out et `docker compose restart` ne sont pas comptés : ils arrêtent proprement chaque processus, ou démarrent de nouveaux pods ;
- un processus a utilisé plus de 90 % de la limite de mémoire de son conteneur dans chacun de ses trois derniers rapports ou, pour une version plus ancienne, qui exécute Node.js, plus de 90 % de son tas ;
- la boucle d'événements d'un processus a été bloquée une seconde ou plus dans chacun de ses trois derniers rapports ;
- aucun processus d'un rôle n'a rendu compte depuis un moment, et les derniers ne se sont pas arrêtés proprement.

Une exécution qui s'est terminée sans arrêt propre a été tuée : le plus souvent pour manque de mémoire, parfois pour un contrôle de santé échoué ou un nœud perdu. Quand elle a utilisé en dernier 90 % ou plus de sa mémoire, OneUptime indique qu'elle en a probablement manqué. Pour donner plus de mémoire à un processus :

- **Docker Compose :** Les conteneurs de OneUptime n'ont pas de limite de mémoire : donnez donc plus de mémoire au serveur. Sur un petit serveur, activez plutôt le profil faible RAM : définissez `ONEUPTIME_COMPOSE_OVERLAY=low-ram` et `SERVER_PRODUCTS=monitoring-and-status-pages` dans `config.env`, puis exécutez `npm start`. Avec ce profil, chaque conteneur a une limite de mémoire : pour augmenter celle de l'application, définissez `mem_limit` sous `app` dans `docker-compose.override.yml`, puis exécutez `npm start`. Lisez ce qu'un conteneur a journalisé avant de s'arrêter avec `docker compose logs app`.
- **Kubernetes :** augmentez `app.resources.limits.memory` dans vos valeurs (de même sous `worker`, `telemetryWriter` ou `ingest` pour ces pods), puis exécutez `helm upgrade`. Lisez ce qu'un pod a journalisé avant son dernier redémarrage avec `kubectl logs --previous <pod>`.

Quand Valkey est arrêté, la page ne peut pas lister les processus, et Santé OneUptime les liste parmi les vérifications qu'il n'a pas pu exécuter.

### Quand des parties de OneUptime exécutent des versions ou des réglages différents

Après une mise à niveau, une partie de OneUptime qui ne l'a pas suivie continue d'exécuter l'ancienne version : un nouveau pod qui ne peut pas tirer son image laisse l'ancien servir, un worker épinglé à une étiquette plus ancienne, un conteneur qui n'a pas été recréé, une sonde globale ou un agent Runbook que vous avez démarré vous-même. **Admin Dashboard > Santé OneUptime > Versions** liste, sur chaque édition, la version, le build et l'édition de ce serveur, chaque processus serveur, chaque sonde globale et ses réplicas, chaque agent Runbook global, et la version que signalent PostgreSQL, ClickHouse et Valkey. Une partie qui exécute une autre version que le serveur est marquée, avec la façon de la mettre à jour.

**Admin Dashboard > Santé OneUptime > Sondes globales** liste ensemble les sondes globales et les agents Runbook globaux, sur chaque édition : si chacun est connecté, sa version par rapport à celle du serveur, et quand il a été vu pour la dernière fois. La ligne d'une sonde globale indique aussi quand elle est en retard, combien de ses réplicas se signalent, combien d'entre eux sont en difficulté, leur charge, combien de résultats ils ont abandonnés, et l'autoscaler qui les exécute. Les constats de Santé OneUptime qui nomment une sonde ou un agent Runbook sont sur sa ligne, et chacun ouvre la vue d'ensemble, où se trouve sa correction. Tant que Runbooks et Code sont tous deux désactivés, aucun travail ne s'exécute sur un agent Runbook : aucun n'est donc listé.

**Admin Dashboard > Santé OneUptime > Sondes globales** liste, sur chaque édition, sous **Réplicas de sonde**, chaque réplica de chaque sonde connectée qui s'est signalé au cours des 5 dernières minutes, avec ce qu'il a signalé : sa version, quand il s'est signalé pour la dernière fois, ce qui ne va pas chez lui et depuis quand il s'exécute, combien de vérifications, de vérifications synthétiques par navigateur et d'interrogations d'équipements réseau il exécute à la fois sur combien il le peut, les résultats en attente d'envoi et ceux qu'il a abandonnés depuis son démarrage, son plus long blocage, sa mémoire, et s'il peut faire un ping et exécuter un navigateur. Le nombre sur lequel porte un constat de Santé OneUptime est mis en évidence : en rouge là où des résultats ou des vérifications ont été perdus, en orange sinon. Santé OneUptime lit d'abord les réplicas de chaque sonde globale connectée, puis ceux des sondes personnalisées qui se sont signalées en dernier, jusqu'à 200 sondes en tout : les constats d'une sonde globale ne sont donc jamais laissés de côté là où de nombreuses sondes personnalisées sont connectées.

Chaque processus serveur indique aussi ce qu'il lit de ses propres réglages. Le haut de **Santé OneUptime**, `npm run doctor` et `HelmChart/Public/diagnose.sh` signalent quand :

- des processus serveur ont exécuté des versions différentes côte à côte pendant plus de 10 minutes, en nommant les rôles et les hôtes de chaque version. Une mise à niveau progressive remplace ses pods en quelques minutes et n'est pas signalée ;
- un réglage que tous les processus doivent partager diffère entre eux pendant plus de 10 minutes : `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `DATABASE_NAME`, `CLICKHOUSE_DATABASE`, `HOST` et `HTTP_PROTOCOL`, et `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` entre les processus app, ingest et worker. Le constat nomme le réglage et les processus de chaque côté, jamais une valeur. Chaque processus compare une empreinte à clé, jamais la valeur ni un simple hachage de celle-ci, et les empreintes ne quittent jamais le serveur ;
- `NODE_TLS_REJECT_UNAUTHORIZED=0`, ou un `ENCRYPTION_SECRET` livré par défaut, est défini dans certains processus et pas dans d'autres, en les nommant, quel que soit le processus qui répond ;
- un réglage a une valeur invalide dans un processus, en nommant les rôles qui utilisent sa valeur par défaut à la place, comme `DATABASE_MAX_OPEN_CONNECTIONS (worker)` ;
- une sonde globale connectée exécute une version éloignée d'une version mineure ou plus de celle du serveur, après que la version du serveur a tourné pendant 10 minutes, ou ses réplicas ont exécuté des versions différentes côte à côte pendant 10 minutes. Les builds de pré-version et de test du serveur ne sont pas comparés.

Pour amener chaque partie à une même version et aux mêmes réglages :

- **Docker Compose :** définissez chaque réglage une seule fois dans `config.env`, retirez-le de tout `docker-compose.override.yml` qui le définit pour un service, et exécutez `npm start`. Il recrée chaque conteneur sur la version que nomme `config.env` (`APP_TAG`). `npm run update` met aussi à jour les sondes et l'agent Runbook que Docker Compose exécute.
- **Kubernetes :** définissez chaque réglage une seule fois pour tous les composants dans vos valeurs, pas dans l'`extraEnv` d'un composant, et exécutez `helm upgrade`. Quand de nouveaux pods ne remplacent pas les anciens, `kubectl rollout status deployment/<name>` et `kubectl describe pod <pod>` montrent pourquoi. Les pods qui ont gardé une ancienne valeur d'un Secret que vous avez changé prennent la nouvelle à leur redémarrage : `kubectl rollout restart deployment/<name>`.
- **Une sonde ou un agent Runbook que vous avez démarré vous-même :** tirez `oneuptime/probe:<release>` ou `oneuptime/runner:<release>` pour la version du serveur, et redémarrez-le.

## Connexions sortant de votre réseau

Cinq connexions sont établies tant que vous ne changez pas un réglage :

- Une fois par jour, l'application demande à l'API de GitHub (`api.github.com`) si une version plus récente est sortie. Elle lit aussi les avis de sécurité publiés par OneUptime, pour que vos administrateurs principaux soient prévenus lorsque l'un d'eux concerne la version que vous exécutez ([Vérifications de mise à jour et de sécurité](/docs/self-hosted/update-checks)). Pour désactiver cela, définissez `updateCheck.disabled: true` dans le chart Helm, ou `DISABLE_UPDATE_CHECK=true` dans `config.env` avec Docker Compose.
- Une fois par jour, l'application communique à `oneuptime.com` l'adresse de votre installation et la version qu'elle exécute, pour que OneUptime sache quelles installations exécutent encore une version présentant une faille de sécurité. Rien n'est envoyé au sujet de vos utilisateurs, de vos projets ou de vos données de supervision. Pour désactiver cela, définissez `instanceCheckIn.disabled: true` dans le chart Helm, ou `DISABLE_INSTANCE_CHECK_IN=true` dans `config.env` avec Docker Compose.
- S'inscrire avec « M'avertir des correctifs de sécurité et des nouvelles versions » coché, comme c'est le cas au départ, envoie à `oneuptime.com` le nom et l'e-mail de la personne, l'entreprise et le numéro de téléphone qu'elle a indiqués, ainsi que l'adresse et la version de votre installation. Décochez cette case sur un réseau sans accès à Internet. Une fois l'appel quotidien ci-dessus désactivé, le formulaire ne propose plus cette case et rien n'est envoyé.
- Sur Kubernetes, les sondes se rabattent sur les résolveurs publics `8.8.8.8` et `1.1.1.1` après le DNS de votre cluster. Définissez `dnsConfig.nameservers` sur `[]` pour que chaque résolution reste sur votre propre DNS.
- Chaque sonde demande à google.com, facebook.com, microsoft.com, youtube.com et apple.com si elle joint toujours Internet : à son démarrage, toutes les dix minutes et après une vérification en échec d'une adresse publique ([Quand une sonde perd son accès à Internet](/docs/probe/custom-probe#quand-une-sonde-perd-son-accès-à-internet)). Pour désactiver cela, définissez `probes.<name>.internetAccessCheckEnabled: false` dans le chart Helm, ou `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` dans `config.env` avec Docker Compose.

Tout le reste ne se connecte vers l'extérieur que lorsque vous l'activez, et chaque connexion a une page qui indique les adresses exactes à autoriser :

| Connexion sortante | Utilisée pour | Pour en savoir plus |
| --- | --- | --- |
| E-mail (SMTP, ou l'API de SendGrid) | Notifications et invitations | [SMTP](/docs/emails/smtp) |
| Twilio | SMS et appels téléphoniques | [Intégration Twilio](/docs/self-hosted/twilio-integration) |
| Le relais push de OneUptime, ou Expo | Notifications push mobiles | [Notifications push](/docs/self-hosted/push-notifications) |
| Slack et Microsoft Teams | Notifications et actions dans l'espace de travail | [Intégration Slack](/docs/self-hosted/slack-integration) |
| Un fournisseur de LLM, comme OpenAI, Anthropic, Microsoft Foundry ou un modèle que vous exécutez vous-même | OneUptime AI | [Fournisseurs de LLM](/docs/ai/llm-provider) |
| `oneuptime.com` | Activer une licence Enterprise en ligne | [Édition Enterprise](/docs/self-hosted/enterprise) |
| Let's Encrypt | Les certificats que OneUptime commande lui-même : pour l'adresse de votre installation avec `PROVISION_SSL=true` (`ssl.provision` dans le chart Helm), et pour les domaines propres des pages de statut | [Certificats des pages de statut](/docs/status-pages/branding-and-domains#certificats-ssl) |
| L'émetteur d'un certificat, à l'adresse que le certificat indique | Demander s'il a révoqué le certificat d'une adresse `https` que vérifie l'un de vos moniteurs | [Surveillance de certificat SSL](/docs/monitor/ssl-certificate-monitor) |
| Mises à jour des signatures de ClamAV, depuis `database.clamav.net` | L'analyse antivirus des fichiers envoyés, une fois activé le ClamAV fourni avec OneUptime | [Analyse antivirus](/docs/forms/sharing-and-security#analyse-antivirus) |
| L'URL de heartbeat que vous définissez, comme celle d'un moniteur Requête entrante sur OneUptime Cloud | Prévenir quelqu'un hors de OneUptime quand lui, ses bases de données ou ses workers s'arrêtent | [Surveiller OneUptime de l'extérieur](/docs/installation/docker-compose#surveiller-oneuptime-de-lextérieur) |

Les connexions dans l'autre sens – SendGrid qui livre les e-mails entrants, Slack et Microsoft Teams qui rappellent – exigent que l'ingress soit joignable depuis Internet. Les adresses privées que l'application et les sondes peuvent joindre, c'est vous qui les choisissez : voir [Accès au réseau privé](/docs/self-hosted/private-network-access).

Le logo de OneUptime voyage à l'intérieur de chaque e-mail qu'envoie OneUptime : il s'affiche donc même sur un réseau sans accès à Internet, et ouvrir un e-mail ne demande rien à aucun autre hôte. Un logo que vous importez vous-même voyage lui aussi à l'intérieur de l'e-mail : votre propre logo lorsqu'il s'agit d'un PNG, d'un JPEG ou d'un GIF, et le logo d'une page de statut lorsqu'il s'agit d'un PNG, d'un JPEG, d'un GIF, d'un WebP ou d'un SVG, dont OneUptime fait une image à la taille de l'en-tête de l'e-mail. Toute autre image que vous importez s'affiche depuis votre URL OneUptime, que les lecteurs de ces e-mails doivent pouvoir joindre, tout comme le logo SVG d'une page de statut dont les mots sont du texte et non des formes.

## Étapes suivantes

:::cards
- [Docker Compose](/docs/installation/docker-compose): Installer tous les composants sur une seule machine.
- [Dimensionnement et planification de capacité](/docs/installation/sizing): Combien de CPU, de mémoire et de disque chaque niveau nécessite.
- [Sondes personnalisées](/docs/probe/custom-probe): Exécuter une sonde dans un autre réseau.
- [Édition Enterprise](/docs/self-hosted/enterprise): Ce qu'ajoutent les images Enterprise, et comment fonctionnent les licences.
:::
