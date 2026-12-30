# Événements de sécurité (SIEM)

OneUptime conserve les événements de sécurité à côté de vos journaux, traces et métriques, et donne à chacun la même forme, [OCSF](https://schema.ocsf.io/) (l'Open Cybersecurity Schema Framework), quel que soit le format dans lequel il est arrivé. Envoyez des événements depuis n'importe quelle source, recherchez-les, et repérez ceux qui comptent avec des règles de détection Sigma, du renseignement sur les menaces et des moniteurs. Ce qu'ils trouvent donne lieu à des [dossiers](/docs/telemetry/security-cases) à traiter, auxquels répondent des playbooks.

:::cards
- [Envoyer des événements](#envoyer-des-événements-de-sécurité): Un POST HTTPS, une sortie Fluent Bit ou une connexion à un produit de sécurité.
- [Rechercher et corréler](#explorer-les-événements-de-sécurité): L'explorateur d'événements et le graphe de corrélation.
- [Chasses](#chasses): Des recherches enregistrées qui s'exécutent selon une planification et préviennent des personnes quand elles trouvent quelque chose.
- [Règles de détection](#règles-de-détection): Des règles Sigma qui ouvrent des dossiers et des alertes.
- [Moniteurs](#moniteurs-dévénements-de-sécurité): Des comptages sur une fenêtre glissante, avec un statut qui se rétablit.
:::

## Fonctionnement

```mermaid title="D'une source de sécurité à une alerte"
flowchart TB
    subgraph sources["Sources"]
        direction LR
        api["API d'ingestion"] ~~~ connections["Connexions : Sentinel,<br/>CrowdStrike et d'autres"]
    end
    sources --> normalize["Normalisés en OCSF,<br/>marqués par la threat intel"]
    normalize --> events["Événements de sécurité"]
    events --> rules["Règles de détection<br/>(Sigma)"]
    events --> monitors["Moniteurs d'événements<br/>de sécurité"]
    rules --> act["Dossiers, alertes<br/>et constats"]
    monitors --> act
```

Ouvrez **Produits → Événements de sécurité**, sous **Sécurité**. Son menu a une section pour chaque partie de la sécurité, et une page à part pour chaque chose qu'elle contient :

| Page | Section | À quoi elle sert |
| --- | --- | --- |
| **Vue d'ensemble** | Vue d'ensemble | La mise en place de la sécurité, ce qui attend quelqu'un maintenant, et la vitesse de traitement des dossiers |
| **Dossiers ouverts** | Dossiers de sécurité | La file d'attente : chaque dossier pas encore fermé, regroupé selon ce qu'il concerne |
| **Attribués à moi** | Dossiers de sécurité | Les dossiers ouverts qui vous sont attribués |
| **Non attribué** | Dossiers de sécurité | Les dossiers ouverts que personne n'a pris en charge |
| **Dossiers fermés** | Dossiers de sécurité | Les dossiers fermés avec un verdict, les plus récents en premier |
| **Tous les dossiers** | Dossiers de sécurité | Chaque dossier, ouvert ou fermé |
| **Événements** | Événements | Rechercher et filtrer tous les événements, et en ouvrir un pour voir tous ses champs |
| **Chasses** | Événements | Des recherches enregistrées depuis Événements, rouvertes en un clic ou exécutées selon une planification qui prévient des personnes quand elles trouvent quelque chose |
| **Bibliothèque de chasses** | Événements | Des chasses prêtes à l'emploi à essayer sur Événements ou à ajouter à vos chasses, chacune avec les événements qu'elle lit et s'ils arrivent |
| **Campagnes** | Événements | Chaque adresse qui a envoyé des requêtes d'attaque, et si l'une de ses requêtes est passée |
| **Risque des entités** | Événements | Chaque utilisateur, hôte et adresse, noté selon ce qui a été trouvé à son sujet cette semaine, les plus à risque d'abord |
| **Corréler** | Événements | Un graphe des événements qui partagent un hôte, un utilisateur ou une adresse IP |
| **Règles de détection** | Détections | Des règles Sigma qui s'exécutent selon un calendrier et ouvrent des dossiers |
| **Exceptions de règle** | Détections | Ce que vos règles ignorent exprès, comme un scanner ou un test planifié, chaque fois avec qui l'a ajouté et pourquoi |
| **Listes de surveillance** | Détections | Les listes auxquelles vos règles comparent les événements, comme les utilisateurs VIP, les hôtes critiques, les hachages de fichiers malveillants connus et les adresses depuis lesquelles les administrateurs peuvent se connecter |
| **Bibliothèque de règles** | Détections | Des règles de détection prêtes à ajouter, chacune avec les événements qu'elle lit et s'ils arrivent, les recommandées étant signalées |
| **Renseignement sur les menaces** | Détections | Des flux STIX/TAXII d'indicateurs malveillants connus |
| **Couverture ATT&CK** | Détections | Les techniques MITRE ATT&CK que couvrent vos règles |
| **Playbooks** | Playbooks | Des étapes qui s'exécutent sur les dossiers, d'elles-mêmes ou à la main |
| **Approbations** | Playbooks | Les étapes de playbook qui attendent que quelqu'un les approuve ou les rejette |
| **Exécutions** | Playbooks | Ce que chaque playbook a fait, étape par étape |
| **Réponse automatique** | Playbooks | Les politiques qui soumettent à un défi ou bloquent une adresse qui attaque dès la détection, chacune avec sa période d'essai et ses garde-fous |
| **Liste de blocage** | Playbooks | Les adresses que votre projet bloque, jusqu'à quand, et où chaque blocage est appliqué |
| **Flux de liste de blocage** | Playbooks | Les URL secrètes depuis lesquelles vos pare-feu et proxies lisent la liste de blocage, et leurs récupérations |
| **Entités protégées** | Playbooks | Les utilisateurs, les hôtes et les adresses qu'aucun playbook ne confine et qu'aucun blocage ne touche |
| **Paramètres** | IA | Si OneUptime AI qualifie chaque nouveau dossier |
| **Connexions** | Connexions | Vos journaux, les produits de sécurité qu'interroge OneUptime et les SIEM auxquels il envoie |
| **Guide de configuration** | Connexions | Des extraits pour envoyer des événements, remplis avec votre clé d'ingestion |
| **Priorités des dossiers** | Paramètres | L'urgence d'un dossier : les priorités propres au projet, la plus urgente en premier |
| **Objectifs de réponse** | Paramètres | La rapidité avec laquelle un dossier de chaque priorité doit être pris en compte et confiné |
| **Statuts des dossiers** | Paramètres | Les étapes par lesquelles passe un dossier, et ce que compte un dossier dans chacune |
| **Champs personnalisés** | Paramètres | Les champs que votre équipe remplit dans chaque dossier, comme l'unité commerciale qu'il concerne |
| **Modèles de notes** | Paramètres | Du texte prêt à l'emploi pour les notes que votre équipe rédige sur ses dossiers |
| **Numérotation** | Paramètres | Le texte placé devant les numéros de dossier, et le numéro que reçoit le prochain dossier |
| **Notation du risque** | Paramètres | Si le risque d'une entité ouvre un dossier, à quel risque, et l'importance de chaque entité |
| **Demandes d'effacement** | Paramètres | Les personnes effacées sur demande, et ce que chaque effacement a changé |

**Détections**, **Playbooks**, **IA**, **Connexions** et **Paramètres**, qu'on configure une fois, restent repliées jusqu'à ce que vous les ouvriez. Nouveau dans la sécurité ? [Bien démarrer avec la sécurité](/docs/telemetry/security-getting-started) la met en place en deux clics.

## Avant de commencer

Seuls les rôles Propriétaire du projet et Administrateur du projet, ainsi que les trois rôles de sécurité, lisent les données de sécurité ; les autres rôles ne voient rien dans Événements de sécurité. Voir [Rôles](/docs/permissions/reference#rôles).

| Rôle | Ce qu'il peut faire |
| --- | --- |
| Administrateur de la sécurité | Tout : événements, dossiers, playbooks, règles de détection, flux de renseignement et connexions |
| Membre de la sécurité | Lire les événements et le renseignement, traiter les dossiers, exécuter des playbooks et approuver leurs étapes, bloquer des adresses, et créer, modifier et supprimer des règles de détection et des flux. Il ne peut ni configurer de playbooks ou de connexions, ni supprimer de données de sécurité. |
| Lecteur de la sécurité | Lire les événements, les dossiers, les playbooks, la liste de blocage, les règles, les flux, les indicateurs et les connexions |

## Envoyer des événements de sécurité

:::steps
### Créer une clé d'ingestion

Ouvrez **Paramètres du projet → Télémétrie & APM → Clés d'ingestion** et cliquez sur **Créer une clé d'ingestion**. Les événements de sécurité utilisent les mêmes clés que le reste de votre télémétrie.

### Envoyer vos événements

Envoyez du JSON à `/security-events/v1/ingest` avec la clé dans `x-oneuptime-token` :

:::tabs
@tab OCSF
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=ocsf" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -H "x-oneuptime-service-name: my-security-source" \
  -d '{ "events": [ { "class_uid": 3002, "severity_id": 4, "status": "Failure", "message": "Failed logon for alice", "actor": { "user": { "name": "alice" } }, "src_endpoint": { "ip": "203.0.113.7", "hostname": "laptop-alice" } } ] }'
```
@tab Google UDM
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=udm" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -d '{ "events": [ { "metadata": { "event_type": "USER_LOGIN" }, "principal": { "hostname": "laptop-alice", "user": { "userid": "alice" }, "ip": ["203.0.113.7"] }, "security_result": [{ "severity": "HIGH", "action": ["BLOCK"] }] } ] }'
```
@tab Generic JSON
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -d '{ "events": [ { "severity": "high", "event_type": "ssh_brute_force", "message": "12 failed SSH logins in 60s", "username": "root", "hostname": "web-01", "src_ip": "203.0.113.7" } ] }'
```
:::

L'endpoint répond `200` dès que les événements sont en file d'attente. Un événement envoyé sans heure, comme ceux-ci, est placé au moment de son arrivée.

### Les retrouver dans Événements

Ouvrez **Produits → Événements de sécurité → Événements**. Les événements apparaissent en quelques secondes, avec leur gravité, leur classe, l'utilisateur, l'hôte et les adresses IP renseignés.
:::

### Formats

| `format` | Ce qu'il lit | Également accepté |
| --- | --- | --- |
| `ocsf` | JSON d'événement OCSF (`class_uid`, `severity_id` et ainsi de suite) | Aucun |
| `udm` | Événements UDM de Google SecOps (Chronicle) (`metadata.event_type` et ainsi de suite) | `chronicle`, `google-secops` |
| `google-secops-alert` | Détections et alertes de Google SecOps : webhooks SOAR et flux de détections | `secops-alert`, `detection` |
| `crowdsec` | Alertes de CrowdSec, telles que son plugin de notification `http` les envoie (voir [CrowdSec](/docs/integrations/crowdsec)) | `crowdsec-alert` |
| `neuvector` | Charges utiles de webhook JSON et syslog de NeuVector (SUSE Security) : menaces à l'exécution, incidents, violations, rapports d'analyse CVE et constats de conformité (voir [NeuVector](/docs/integrations/neuvector)) | `neuvector-webhook` |
| `generic` | Tout autre JSON, lu d'après des noms de champs courants | Aucun |

Indiquez le format avec `?format=`, avec l'en-tête `x-oneuptime-security-event-format` ou avec un champ `"format"` de premier niveau. Si vous l'omettez, le format de chaque événement est déterminé séparément, si bien qu'un même webhook peut mêler détections et événements bruts.

- Le corps peut être un événement, un tableau d'événements ou `{ "events": [...] }`.
- Un lot peut être compressé avec gzip et envoyé avec `Content-Encoding: gzip` : il est lu comme le même lot non compressé. La sortie `http` de Fluent Bit compresse avec `compress gzip`, le sink `http` de Vector avec `compression = "gzip"` et la sortie `http` de Logstash avec `http_compression => true`. Seul le JSON est lu compressé : un corps compressé de tout autre type est refusé avec `400`.
- L'en-tête `x-oneuptime-service-name` nomme le service de télémétrie auquel appartiennent les événements. Sans lui, ils appartiennent au service nommé d'après le produit ou le fournisseur du premier événement, ou à `Security Events`.
- Rien n'est écarté faute de correspondance : chaque champ de la source arrive dans les attributs de l'événement.

### Champs du JSON générique

Un événement générique est lu d'après des noms de champs courants :

| Champ de l'événement | Lu depuis le premier de |
| --- | --- |
| `message` | `message`, `msg`, `summary`, `description`, `title` |
| `severityName` | `severity`, `severity_name`, `level`, `priority`, `risk_level` |
| `time` | `timestamp`, `time`, `@timestamp`, `event_time`, `created_at` |
| `principalUser` | `user`, `username`, `user_name`, `account`, `actor` |
| `principalHost` | `host`, `hostname`, `computer`, `device`, `machine` |
| `principalIp` | `source_ip`, `src_ip`, `client_ip`, `ip` |
| `targetIp` | `destination_ip`, `dest_ip`, `dst_ip`, `target_ip` |
| `className` | `event_type`, `category`, `type`, `action` |
| `ruleName` | `rule`, `rule_name`, `signature`, `detection` |
| `productName` | `product`, `product_name`, `source`, `log_source` |
| `processName` | `process_name`, `process.name`, `proc.name`, `comm` |
| `processPath` | `process_path`, `Image`, `NewProcessName`, `exe`, `process.executable` |
| `processCommandLine` | `command_line`, `CommandLine`, `cmdline`, `process.command_line`, `proc.cmdline`, `process` |
| `parentProcessName` | `parent_process_name`, `process.parent.name`, `proc.pname` |
| `parentProcessPath` | `parent_process_path`, `ParentImage`, `ParentProcessName`, `process.parent.executable` |
| `parentProcessCommandLine` | `parent_command_line`, `ParentCommandLine`, `process.parent.command_line`, `proc.pcmdline` |

Un mot de gravité devient un niveau OCSF : `info` se lit Informational, `warning` Low, `error` Medium, `alert` Critical et `emergency` Fatal.

### Transférer avec Fluent Bit

Pour envoyer des journaux de sécurité que vous collectez déjà, par exemple ceux d'auditd, de syslog ou de Falco, ajoutez à Fluent Bit une sortie `http` :

```ini title="fluent-bit.conf"
[OUTPUT]
    Name             http
    Match            security.*
    Host             oneuptime.com
    Port             443
    tls              On
    URI              /security-events/v1/ingest
    Format           json
    compress         gzip
    Json_date_key    timestamp
    Json_date_format iso8601
    Header           x-oneuptime-token YOUR_INGESTION_TOKEN
    Header           x-oneuptime-service-name my-security-source
    Retry_Limit      5
```

La page **Guide de configuration**, sous **Connexions**, contient ces extraits avec votre propre hôte et votre clé déjà remplis.

### Trouver des événements de sécurité dans vos journaux

La carte **Vos journaux**, en haut de **Connexions**, fait des journaux que vous envoyez déjà à OneUptime une source. Avec **Trouver des événements de sécurité dans vos journaux** activé, les nouveaux journaux du projet sont lus chaque minute, et chaque connexion SSH ou Windows, commande sudo, entrée d'audit d'un cloud, enregistrement CEF ou LEEF d'un produit de sécurité, enregistrement d'un pare-feu Palo Alto Networks, FortiGate ou Cisco ASA, entrée d'audit Kubernetes, attaque web et requête visant un fichier sensible qu'ils contiennent est stocké comme événement de sécurité. Voir [Bien démarrer avec la sécurité](/docs/telemetry/security-getting-started#trouver-des-événements-de-sécurité-dans-vos-journaux) pour ce que couvre chaque type.

Chaque type parvient à OneUptime sous forme de journaux ordinaires :

| Type | L'envoyer depuis |
| --- | --- |
| Connexions SSH, sudo | Le journal système ou le journal d'authentification d'une machine Linux, avec l'[OpenTelemetry Collector](/docs/telemetry/host-otel-collector) |
| Événements Windows | Le récepteur `windowseventlog` du collecteur sur la machine, ou un transmetteur qui écrit chaque événement en JSON, comme NXLog ou Winlogbeat. Un [hôte](/docs/telemetry/hosts) ajouté à OneUptime lit aussi Sysmon, Microsoft Defender et PowerShell là où il en a |
| AWS CloudTrail | Un trail livré à CloudWatch Logs, lu par le récepteur `awscloudwatch` du collecteur, ou, pour un compte connecté sous **Cloud**, [Journaux d'audit cloud](#lire-les-journaux-daudit-de-vos-comptes-cloud) |
| Journaux d'audit Google Cloud | Un récepteur de journaux vers Pub/Sub, lu par le récepteur `googlecloudpubsub` du collecteur avec `encoding: raw_text`, ou, pour un projet connecté sous **Cloud**, son [flux](/docs/telemetry/cloud-streaming-google-cloud) ou [Journaux d'audit cloud](#lire-les-journaux-daudit-de-vos-comptes-cloud) |
| Journaux d'activité Azure et d'Entra ID | Un paramètre de diagnostic qui diffuse vers un Event Hub, lu par le récepteur `azureeventhub` du collecteur avec `format: raw`, ou vers le hub d'événements du [flux](/docs/telemetry/cloud-streaming-azure) d'un abonnement connecté, ou, pour le journal d'activité d'un abonnement connecté sous **Cloud**, [Journaux d'audit cloud](#lire-les-journaux-daudit-de-vos-comptes-cloud) |
| Journaux Azure Key Vault, Storage et SQL | Le paramètre de diagnostic d'une ressource, diffusant vers un Event Hub et lu par le récepteur `azureeventhub` du collecteur avec `format: raw`, ou les paramètres de diagnostic du [flux](/docs/telemetry/cloud-streaming-azure) d'un abonnement connecté, quand il diffuse les journaux. Voir [Journaux d'audit propres aux ressources Azure](#journaux-daudit-propres-aux-ressources-azure) |
| Piste d'audit OpenStack | Les notifications et le filtre d'audit d'un cloud envoyés vers ses journaux avec `driver = log`, lus par le [profil de journaux](/docs/telemetry/openstack#qui-a-fait-quoi) de l'agent |
| CEF, LEEF | Le syslog du produit, relayé par [rsyslog](/docs/telemetry/syslog) |
| Palo Alto Networks, FortiGate, Cisco ASA | Le syslog propre au pare-feu, relayé par [rsyslog](/docs/telemetry/syslog) |
| Journaux d'audit Kubernetes | Le fichier de journal d'audit du serveur d'API, lu par le récepteur `filelog` du collecteur |
| Attaques web | Le journal d'accès d'un serveur web, ou celui de HAProxy, lu par le récepteur `filelog` du collecteur |

Sur **Vos journaux**, chaque type indique quand il a été trouvé pour la dernière fois, et **Vérifier une ligne de journal** montre ce que devient une ligne que vous collez, avant qu'il en arrive une. OneUptime lit la ligne comme les analyses lisent vos journaux, avec vos [proxys de confiance](#proxys-de-confiance) et les paramètres de vos journaux d'accès, pour désigner le client que désignera l'événement enregistré, et n'enregistre rien.

Une menace qu'un produit de sécurité écrit dans vos journaux, comme une détection CEF ou LEEF ou une menace Palo Alto Networks, FortiGate ou Cisco ASA, ouvre un [dossier](/docs/telemetry/security-cases) comme le fait l'alerte d'un produit connecté, et accroît le risque de l'utilisateur, de l'hôte ou de l'adresse qu'elle nomme. **Ouvrir des dossiers à partir de**, sur **Vos journaux**, indique à partir de quelle gravité : **Élevé et au-dessus** sauf si vous en choisissez une autre, ou **Jamais**. Les authentifications du produit et les connexions qu'il bloque restent des événements, que vos règles lisent.

Un enregistrement qui parvient à OneUptime par deux voies est stocké une seule fois : une authentification Microsoft Entra ID lue par sa connexion et exportée par Azure dans vos journaux, un enregistrement CloudTrail présent dans vos journaux et dans le journal d'audit d'un compte AWS connecté, ou un enregistrement d'audit qu'envoie le flux d'un compte cloud et que **Journaux d'audit cloud** lit aussi.

#### Journaux d'audit propres aux ressources Azure

Un Key Vault, un compte de stockage et une base de données Azure SQL tiennent chacun leur propre journal d'audit, qui consigne chaque requête. Seul ce qu'une équipe de sécurité examine devient un événement de sécurité :

| Ressource | Ce qui devient un événement de sécurité |
| --- | --- |
| Key Vault (`AuditEvent`) | Une requête que le coffre a refusée ; un secret délivré ; un secret, une clé, un certificat ou le coffre lui-même supprimé, purgé ou sauvegardé ; sa stratégie d'accès modifiée ; et une modification de ce qu'il contient. Pas la réponse 401 que reçoit tout client d'un SDK Azure à son premier appel, fait sans jeton pour connaître le locataire : Key Vault l'enregistre sous son opération `Authentication` |
| Compte de stockage (`StorageRead`, `StorageWrite`, `StorageDelete`) | Une requête refusée faute de droit ; une requête servie sans aucune information d'identification, hormis les pages d'un site web statique et une requête préliminaire CORS ; la liste d'accès d'un conteneur, d'un partage, d'une file d'attente ou d'une table modifiée, ou l'un d'eux supprimé en entier ; et une écriture ou une suppression signée par une signature d'accès partagé (SAS). Pas une lecture réussie, même par SAS |
| Azure SQL (`SQLSecurityAuditEvents`) | Une authentification échouée ; une authentification sur une nouvelle connexion, et non la réutilisation d'une connexion d'un pool ; une autorisation accordée, refusée ou révoquée, un membre d'un rôle ou un mot de passe modifié, un emprunt d'identité, et un login, un utilisateur ou un rôle créé, modifié ou supprimé ; et une action dont la vérification d'autorisation a échoué. Pas un lot, qui fait l'essentiel d'un audit |

Les lectures réussies d'un compte de stockage sont l'essentiel de ce qu'il journalise : une SAS est la façon dont la plupart des applications remettent des fichiers aux navigateurs. Elles restent dans les journaux, entières, sur l'onglet **Journaux** du compte : cherchez-y `"type":"SAS"` pour voir ce qu'une signature d'accès partagé a lu. Chaque événement nomme sa ressource par son ID, et celui d'un service de stockage aussi son compte, il apparaît donc sur la page **Événements de sécurité** de cette ressource, et un enregistrement qui arrive deux fois est stocké une seule fois.

### Lire les journaux d'audit de vos comptes cloud

Un compte AWS, un projet Google Cloud ou un abonnement Azure [connecté sous **Cloud**](/docs/telemetry/cloud-accounts) n'a besoin d'aucun pipeline de journaux. Activez **Journaux d'audit cloud**, sous **Vos données OneUptime** sur **Connexions**, et chaque lecture du compte conserve son journal d'audit comme événements de sécurité :

| Cloud | Ce qui est lu |
| --- | --- |
| AWS | Les événements de gestion de CloudTrail qui modifient quelque chose, dans chaque Région qu'utilise le compte : connexions à la console, modifications et appels refusés par AWS |
| Google Cloud | Le journal d'audit Admin Activity : modifications des ressources et de qui peut y accéder, et appels refusés par Google |
| Azure | Le journal d'activité : modifications faites dans l'abonnement, opérations qui ont échoué, refus d'Azure Policy et alertes de Defender for Cloud |

- Chaque enregistrement est lu comme **Vos journaux** le lit depuis un pipeline, si bien que les règles CloudTrail, Google Cloud et Azure de la bibliothèque de règles le reconnaissent.
- Un événement est horodaté au moment où il est stocké, l'heure propre de l'enregistrement étant dans `oneuptime.cloud.record_time` : un journal d'audit arrive dans OneUptime avec quelques minutes de retard, et une règle lit les événements selon leur heure.
- La lecture du compte n'apporte rien de plus : les événements de données, les journaux Data Access et les journaux de Microsoft Entra ID passent toujours par **Vos journaux** ou par une [connexion](/docs/integrations/microsoft-entra-id).
- Chaque événement nomme les ressources cloud dont parle son enregistrement par leurs propres identifiants - un ARN, un ID de ressource Azure, un nom de ressource Google Cloud -, il apparaît donc sur la page **Événements de sécurité** de chacune, et sur celle d'une fonction serverless dès que sa télémétrie définit `cloud.account.id` et `cloud.region`.

### Les propres sondes de OneUptime dans vos flux réseau

Activez **Flux réseau**, sous **Vos données OneUptime** sur **Connexions**, et les flux que vos appareils réseau exportent sont lus pour y trouver des scans de ports, des balayages réseau, du trafic avec des adresses malveillantes connues et de gros transferts sortants. Le travail d'une sonde y ressemble à un scan : interroger 40 appareils en SNMP atteint le port 161 sur 40 hôtes toutes les cinq minutes. Le trafic de l'une des propres sondes de OneUptime qui correspond exactement à ce que la sonde est configurée pour faire est donc mis de côté :

- les appareils réseau qu'elle interroge, par ping et en SNMP sur leur port ;
- la plage de chacune de ses découvertes, pendant que le scan tourne ;
- les hôtes et les ports que ses moniteurs vérifient.

Il est conservé comme un événement informatif, `oneuptime-probe-traffic`, qui nomme la sonde, et aucune règle ne le lit. **Flux réseau** indique combien a été mis de côté au cours du dernier jour, avec **Les voir**. Tout le reste venant de l'adresse d'une sonde est compté comme le trafic de n'importe qui, et un balayage ou un scan au-delà du travail de la sonde est signalé, en nommant la sonde. Une sonde est reconnue à l'adresse depuis laquelle elle se signale et aux adresses de ses propres interfaces réseau, qu'elle liste à chaque fois qu'elle se signale. Une sonde personnalisée sans réseau de l'hôte, comme un pod Kubernetes ou un conteneur sur un réseau bridge Docker, est aussi reconnue aux adresses de son hôte, que lui indique `PROBE_HOST_IP_ADDRESSES` : tant qu'elle ne les a pas, ses interrogations partent d'une adresse à laquelle elle n'est pas reconnue et sont signalées comme des balayages. Voir [Ce qu'une sonde envoie quand elle se signale](/docs/probe/custom-probe#ce-quune-sonde-envoie-quand-elle-se-signale).

### Connecter un produit de sécurité

**Connexions** interroge un produit de sécurité pour vous et importe ses nouveaux enregistrements comme événements de sécurité. Une connexion conserve les paramètres du produit et un identifiant chiffré ; un worker l'interroge à l'intervalle que vous fixez et ignore les enregistrements déjà importés. Un identifiant enregistré n'est jamais envoyé qu'à l'adresse pour laquelle il a été saisi : modifier le serveur, la région ou le locataire le redemande.

| Produit | Importe | Guide de configuration |
| --- | --- | --- |
| Google SecOps (Chronicle) | Détections de règles, détections sélectionnées et alertes, comme Detection Findings | [Google SecOps](/docs/integrations/google-secops) |
| Microsoft Sentinel | Incidents, comme Incident Findings | [Microsoft Sentinel](/docs/integrations/microsoft-sentinel) |
| Microsoft Defender XDR | Alertes, comme Detection Findings | [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr) |
| CrowdStrike Falcon | Alertes, comme Detection Findings | [CrowdStrike Falcon](/docs/integrations/crowdstrike-falcon) |
| Splunk Enterprise Security | Notable events, ou toute recherche, comme Detection Findings | [Splunk Enterprise Security](/docs/integrations/splunk) |
| Elastic Security | Alertes de détection, comme Detection Findings | [Elastic Security](/docs/integrations/elastic-security) |
| AWS Security Hub | Findings, comme Detection et Compliance Findings | [AWS Security Hub](/docs/integrations/aws-security-hub) |
| Okta System Log | Événements de connexion, de MFA, de compte et de stratégie | [Okta System Log](/docs/integrations/okta) |
| Microsoft Entra ID | Connexions, modifications d'annuaire et détections de risque, si vous le choisissez les connexions en arrière-plan et d'applications qui ont échoué, et, du journal d'audit Microsoft 365, les transferts de courrier, les partages et les verdicts d'hameçonnage | [Microsoft Entra ID](/docs/integrations/microsoft-entra-id) |
| Google Workspace | Connexions, détections propres à Google, modifications d'administration et accès accordés aux applications, et partages Drive | [Google Workspace](/docs/integrations/google-workspace) |
| Cloudflare | Ce que son pare-feu a bloqué, soumis à un challenge et journalisé en périphérie, en HTTP Activity | [Cloudflare](/docs/integrations/cloudflare) |
| CrowdSec | Les alertes que son plugin de notification envoie, comme Detection Findings, et le bannissement des adresses que vous bloquez | [CrowdSec](/docs/integrations/crowdsec) |
| NeuVector | Alertes d'exécution de conteneurs et rapports d'analyse CVE poussés par webhook JSON, ainsi que la mise en quarantaine de conteneurs depuis les playbooks | [NeuVector](/docs/integrations/neuvector) |

- Les alertes propres au produit d'un niveau égal ou supérieur à **Ouvrir des dossiers à partir de** (**Élevé et au-dessus** sauf si vous choisissez un autre niveau, ou **Jamais**) ouvrent des [dossiers](/docs/telemetry/security-cases), regroupées selon l'utilisateur, l'hôte ou l'adresse qu'elles concernent.
- Une connexion lit les enregistrements selon le moment où le produit les a créés, pas selon le moment de l'activité qu'ils décrivent. Une règle SIEM qui s'exécute toutes les heures crée des détections bien après les événements correspondants, et elles sont tout de même importées.
- La première interrogation remonte 24 heures en arrière, donc une nouvelle connexion montre tout de suite des enregistrements récents.
- Une connexion CrowdSec n'est jamais interrogée : CrowdSec envoie chaque alerte dès qu'il la déclenche, par la notification que donne **Envoyer les alertes**, dans la ligne de la connexion.
- **Tester la connexion**, dans la ligne de la connexion, vérifie l'accès au produit et que les workers de OneUptime tournent, sans rien importer. **Exécuter maintenant** interroge immédiatement.

## Ce que contient un événement

Chaque événement est stocké avec des champs typés et son payload source :

| Groupe | Champs |
| --- | --- |
| Classification | `categoryName`, `className`, `activityName`, `statusName`, avec leurs ID OCSF (`categoryUid`, `classUid`) |
| Gravité | `severityName`, l'une des valeurs Unknown, Informational, Low, Medium, High, Critical, Fatal ou Other, et `severityId` |
| Qui l'a fait | `principalUser`, `principalHost`, `principalIp`, `principalProcess` |
| Ce qui a été touché | `targetUser`, `targetHost`, `targetIp`, `targetPort`, `targetResource` |
| Le processus | `processName`, `processPath` et `processCommandLine` : dans une activité de processus, le processus lancé, ouvert, injecté ou arrêté, sinon le processus qui a agi. `parentProcessName`, `parentProcessPath` et `parentProcessCommandLine` : le processus qui l'a lancé |
| Source | `productName`, `vendorName`, `ruleId`, `ruleName`, `eventUid` |
| Contenu | `message`, `mitreTactics`, `mitreTechniques` et `observables` : chaque utilisateur, hôte, adresse IP, domaine et hash extrait de l'événement |
| Attributs | Tout le payload source, aplati en clés à points |

Les événements stockés avant OneUptime 14.0.84 laissent vides les champs de processus et ne nomment leur processus que par `principalProcess`, le processus qui a agi. Ils ne sont pas complétés après coup : ils gardent ce avec quoi ils ont été stockés jusqu'à la fin de leur rétention.

### Quelle adresse un événement désigne

Un événement ne désigne l'adresse d'où vient une requête que lorsque l'expéditeur de la requête n'a pas pu l'écrire lui-même. Cette adresse est vérifiée et devient l'**IP source** de l'événement : les règles de détection la comptent, le renseignement sur les menaces la compare à ses listes, et le **Plan de réponse** d'un dossier propose de la bloquer. Toute autre adresse qu'une requête désigne n'est que déclarée : l'événement la garde comme **IP déclarée**, et rien ne la compte ni ne la bloque.

- L'adresse propre de la connexion est vérifiée : la `network.peer.address` d'un span serveur, le premier champ d'une ligne du journal d'accès d'un serveur web, ou le client que HAProxy écrit en premier dans ses propres lignes. Personne ne peut l'écrire dans une requête.
- Derrière un proxy auquel vous faites confiance, l'adresse de la connexion est celle du proxy, et le client est l'adresse que le proxy a transmise dans `X-Forwarded-For`. Chaque proxy ajoute l'adresse d'où il a reçu la connexion, donc OneUptime lit l'en-tête depuis la droite et prend la première adresse qui n'est pas un proxy auquel vous faites confiance. Ce qu'un expéditeur écrit dans l'en-tête se retrouve à sa gauche et reste une déclaration.
- Une adresse qu'une requête donne sur elle-même est déclarée : `client.address`, que l'instrumentation remplit depuis la gauche de l'en-tête, le reste de `X-Forwarded-For`, et `Forwarded`.

Une adresse déclarée n'est jamais bloquée depuis un dossier : n'importe qui peut envoyer `X-Forwarded-For: 192.0.2.44`, et un blocage couperait quiconque possède 192.0.2.44. Un événement qui n'a qu'une adresse déclarée a un **Plan de réponse** qui vous demande de trouver la vraie dans les journaux de votre répartiteur de charge ou de votre pare-feu.

Un événement dont un proxy de confiance a transmis le client indique par quels proxys il est passé, dans **Transmis par** : dans l'ordre où `X-Forwarded-For` les liste, l'adresse propre de la connexion en dernier. Ils figurent dans `oneuptime.request.forwarded_by`, et **Vérifier une ligne de journal** indique pourquoi chacun est fiable.

Enregistrez deux choses sur les spans serveur de votre application pour que ses adresses soient vérifiées : l'adresse propre de la connexion, `network.peer.address`, que définissent les instrumentations HTTP d'OpenTelemetry, et, derrière un proxy, l'en-tête `X-Forwarded-For`, qu'elles enregistrent comme `http.request.header.x-forwarded-for` dès que vous l'indiquez dans `OTEL_INSTRUMENTATION_HTTP_CAPTURE_HEADERS_SERVER_REQUEST`. Un journal d'accès JSON se lit de la même façon : son champ client, comme `remote_addr`, est l'adresse de la connexion, et son champ `http_x_forwarded_for` est l'en-tête.

#### Proxys de confiance

Les Événements de sécurité font confiance à un proxy pour dire qui était son client quand son adresse est :

| De confiance | Pourquoi |
| --- | --- |
| Listée sous **Proxys de confiance** | Vous l'avez listée |
| Dans les plages publiées d'un service en périphérie que vous avez connecté, comme [Cloudflare](/docs/integrations/cloudflare) | Tant que la connexion existe |
| L'un de vos propres répartiteurs de charge d'application : ses adresses publiques, les propres adresses privées d'un répartiteur de charge AWS, le sous-réseau d'un Azure Application Gateway, ou un sous-réseau proxy réservé de Google Cloud depuis lequel seuls vos Application Load Balancers se connectent | Sauf si vous désactivez **Vos répartiteurs de charge** |
| L'un des front-ends de Google, derrière votre Google Cloud Application Load Balancer | Avec vos répartiteurs de charge, sauf si l'un de vos répartiteurs de charge proxy TCP ou SSL se connecte aussi depuis ces front-ends |
| Privée, de bouclage ou lien-local, comme `10.0.0.5` | Tant que **Adresses privées** est activé |

Les adresses depuis lesquelles se connecte l'un de vos répartiteurs de charge qui travaillent au niveau TCP ne sont jamais fiables, même listées : voir [Les proxys qui travaillent au niveau TCP](#les-proxys-qui-travaillent-au-niveau-tcp).

**Événements de sécurité → Connexions → Plus de paramètres** contient **Proxys de confiance**, la liste que vous écrivez, et **Fiables automatiquement**, qui montre le reste et pourquoi. Listez un proxy sous **Proxys de confiance**, une adresse ou une plage par ligne, quand rien d'autre ne lui fait confiance : un CDN que vous n'avez pas connecté, un répartiteur de charge qui atteint votre application par Internet, un proxy inverse comme nginx sur un serveur à adresse publique devant votre application, ou, tant que **Adresses privées** est désactivé, un proxy HTTP au sein de votre réseau, comme votre ingress. Tant que vous ne le faites pas, chaque attaque qui passe par lui est attribuée au proxy. Une plage plus large que celle d'un proxy, comme `0.0.0.0/0`, est refusée : elle ferait confiance à toutes les adresses, et n'importe qui pourrait choisir l'adresse à laquelle une attaque est attribuée. Un Propriétaire du projet, un Administrateur du projet ou un Administrateur de la sécurité modifie la liste, et chaque modification figure dans le [journal d'audit](/docs/configuration/audit-logs) du projet.

Vos propres répartiteurs de charge d'application sont ceux que listent vos [comptes cloud connectés](/docs/telemetry/cloud-accounts) : les AWS Application Load Balancers, les AWS Classic Load Balancers dont chaque écouteur est HTTP ou HTTPS, les Google Cloud Application Load Balancers et les Azure Application Gateways. Chacun ajoute à `X-Forwarded-For` le client qu'il transmet, et chacun est considéré comme fiable d'après les adresses depuis lesquelles il atteint votre application, pour qu'une attaque passant par lui ne soit jamais attribuée au répartiteur de charge :

- Ses adresses publiques. Un répartiteur de charge Google Cloud ajoute sa propre adresse après celle du client, et un Application Gateway atteint un backend public depuis sa propre adresse.
- Les propres adresses privées d'un répartiteur de charge AWS, depuis lesquelles il atteint votre application : ses interfaces réseau dans ses sous-réseaux. Rien d'autre dans ces sous-réseaux n'est considéré comme fiable. OneUptime les lit avec `ec2:DescribeNetworkInterfaces` ; si **Fiables automatiquement** indique que les adresses privées d'un répartiteur de charge n'ont pas pu être lues, relancez la commande de configuration de votre connexion AWS. Les nouvelles adresses d'un répartiteur de charge sont fiables après la prochaine lecture de son compte cloud.
- Le sous-réseau d'un Azure Application Gateway, qui ne peut contenir que des Application Gateways, tant que chaque gateway qui s'y trouve transmet du HTTP. Un gateway doté d'un écouteur TCP ou TLS fait suivre ce qu'un client a écrit, donc ni son sous-réseau ni son adresse publique ne sont fiables.

**Vos répartiteurs de charge**, sur **Fiables automatiquement**, les liste, et un Propriétaire du projet, un Administrateur du projet ou un Administrateur de la sécurité peut le désactiver.

Derrière un Application Load Balancer externe global de Google Cloud, ou un classique, les connexions de votre application viennent des front-ends de Google, et non de l'adresse propre du répartiteur de charge. Tant qu'un projet Google Cloud connecté en a un, les Événements de sécurité font donc aussi confiance aux plages des front-ends : `35.191.0.0/16`, `130.211.0.0/22` et `2600:2d00:1:1::/64`, comme les listent les [règles de pare-feu de l'équilibrage de charge](https://cloud.google.com/load-balancing/docs/firewall-rules) de Google. **Vos répartiteurs de charge** les montre sur la dernière ligne de la liste, avec les répartiteurs de charge qui les amènent, et son interrupteur les désactive aussi. Personne en dehors de Google ne se connecte depuis ces plages, et leur faire confiance ne permet jamais à quiconque de désigner un client : une requête qui passe par le répartiteur de charge de quelqu'un d'autre termine son `X-Forwarded-For` par l'adresse de ce répartiteur de charge, qui n'est pas le vôtre, donc l'événement désigne celle-ci. Mais les répartiteurs de charge proxy TCP et SSL de Google se connectent depuis les mêmes plages et font suivre une requête telle que le client l'a envoyée : tant que l'un des vôtres existe, ou que tous les répartiteurs de charge n'ont pas pu être listés, les plages ne sont pas fiables, et la ligne dit pourquoi. Si un tel répartiteur de charge se trouve dans un projet Google Cloud que vous n'avez pas connecté, connectez-le, ou désactivez **Vos répartiteurs de charge**. Les anciennes versions de cette documentation disaient de lister `35.191.0.0/16` et `130.211.0.0/22` sous **Proxys de confiance** : tant que l'un de vos répartiteurs de charge proxy TCP ou SSL se connecte depuis ces plages, elles ne sont pas fiables même listées, et **Proxys de confiance** signale chacune de vos plages qui les contient. Vous pouvez les retirer de la liste : **Vos répartiteurs de charge** leur fait confiance quand c'est sans risque.

Rien d'autre chez vous n'est fiable automatiquement : ni vos hôtes, nœuds Kubernetes, sondes ou machines virtuelles, ni une passerelle NAT, ni un Network, Gateway ou Azure Load Balancer. Ils ne transmettent personne, ou font suivre une requête telle qu'elle est arrivée, donc ce qui s'exécute sur eux pourrait désigner n'importe quel client : une requête qu'un moniteur envoie avec ses propres en-têtes, un pod, un ordinateur portable derrière la passerelle. Si l'un d'eux est votre proxy, ajoutez-le à **Proxys de confiance**. Un ingress Kubernetes est fiable comme le répartiteur de charge qu'il est : un ingress GKE est un Google Cloud Application Load Balancer, un ingress Application Gateway d'AKS un Application Gateway, et un ingress EKS de classe `alb` un AWS Application Load Balancer. Un contrôleur d'ingress dans votre cluster transmet depuis une adresse privée, fiable tant que **Adresses privées** est activé ; tant qu'il est désactivé, listez ses adresses.

Une modification de l'un de ces éléments prend effet en moins d'une minute, et un nouveau répartiteur de charge devient fiable en moins de cinq.

#### Les proxys qui travaillent au niveau TCP

Un proxy qui travaille au niveau TCP n'ajoute rien à `X-Forwarded-For` : il fait suivre l'en-tête que le client a écrit, et votre application voit la connexion venir du proxy. Considéré comme fiable, il laisserait un client choisir l'adresse à laquelle une attaque est attribuée, et faire bloquer l'adresse de quelqu'un d'autre. C'est le cas d'un AWS Network Load Balancer sans conservation de l'adresse IP du client, des proxy Network Load Balancers de Google Cloud, de HAProxy en `mode tcp`, du module `stream` de nginx et d'un Service Kubernetes avec `externalTrafficPolicy: Cluster`, qui remet à votre ingress chaque connexion depuis l'adresse d'un nœud.

OneUptime trouve ceux que listent vos [comptes cloud connectés](/docs/telemetry/cloud-accounts), et ne fait jamais confiance aux adresses depuis lesquelles ils se connectent, même quand **Proxys de confiance** les liste :

- Un proxy Network Load Balancer régional ou interrégional de Google Cloud : le sous-réseau proxy réservé de sa région et de son réseau VPC, que partagent tous les répartiteurs de charge qui s'y trouvent, par sa plage IPv4 et, quand le sous-réseau est en double pile, par sa plage IPv6. Tant que seuls vos Application Load Balancers utilisent un sous-réseau proxy réservé, rien d'autre ne peut s'y trouver, et il est fiable comme le leur.
- Un proxy Network Load Balancer externe global ou classique de Google Cloud : les front-ends de Google.
- Un AWS Network Load Balancer qui ne conserve pas l'adresse du client lui-même, depuis ses propres adresses, une dans chacun de ses sous-réseaux, si bien que tout autre proxy à vous dans ces sous-réseaux reste fiable : un avec un groupe cible d'instances ou d'adresses IP, en TCP ou TLS, dont la conservation de l'adresse IP du client est désactivée (les cibles IP l'ont désactivée tant que vous ne l'activez pas) ; un en double pile, qui remet un client IPv6 à des cibles IPv4 depuis sa propre adresse ; ou un dont OneUptime n'a pas pu lire les groupes cibles. Tant que ses propres adresses ne peuvent pas être lues, aucun de ses sous-réseaux n'est fiable.
- Un AWS Classic Load Balancer avec un écouteur TCP ou SSL, depuis les sous-réseaux où il se trouve.
- Un Azure Application Gateway doté d'un écouteur TCP ou TLS : son sous-réseau et son adresse publique.

**Fiables automatiquement** les liste sous **Pas considérées comme fiables, même listées**, chacun avec la raison. Derrière l'un d'eux, gardez l'adresse du client lui-même sur la connexion : activez la conservation de l'adresse IP du client, ou placez un Application Load Balancer devant. Les répartiteurs de charge AWS sont lus avec l'inventaire de votre compte cloud, donc une modification apparaît après sa prochaine lecture.

Pour un proxy que OneUptime ne peut pas voir, désactivez **Adresses privées**, sur **Fiables automatiquement**. Désactivé, une adresse privée n'est fiable que si elle est listée sous **Proxys de confiance** ou appartient à l'un de vos répartiteurs de charge ; listez donc d'abord vos proxys HTTP au sein de votre réseau : tant que vous ne le faites pas, chaque attaque qui passe par l'un d'eux lui est attribuée. Un nouveau projet commence avec **Adresses privées** désactivé. Un projet d'avant continue de faire confiance aux adresses privées comme avant : **Fiables automatiquement** dit ce que cela risque, et la **Vue d'ensemble** des Événements de sécurité aussi, une seule fois, à qui peut le changer, jusqu'à ce qu'il soit désactivé ou que quelqu'un masque l'avis. Un Propriétaire du projet, un Administrateur du projet ou un Administrateur de la sécurité le change, et chaque modification figure dans le journal d'audit du projet.

Quel que soit votre choix, une adresse n'est jamais bloquée automatiquement quand elle est passée par une adresse privée qui n'est ni listée ni l'un de vos répartiteurs de charge : la [réponse automatique](/docs/telemetry/security-automatic-response) la laisse à une personne, et l'étape **Bloquer une adresse** d'un playbook attend une approbation, même celle dont l'approbation est désactivée, en nommant le proxy par lequel elle est passée. Le **Plan de réponse** d'un dossier le dit à côté du blocage de l'adresse : par quel proxy elle est passée, pourquoi OneUptime ne fait pas confiance à ce proxy, et comment le lister. Une personne qui la bloque depuis là décide elle-même. Derrière un proxy HTTP privé à vous, listez-le sous **Proxys de confiance**, et la réponse automatique agit sur ce qu'il transmet.

#### Journaux d'accès qui se terminent par X-Forwarded-For

Derrière un répartiteur de charge, beaucoup de serveurs web journalisent l'adresse transmise en dernier, comme le fait le format `main` de nginx lui-même :

```nginx
log_format main '$remote_addr - $remote_user [$time_local] "$request" '
                '$status $body_bytes_sent "$http_referer" '
                '"$http_user_agent" "$http_x_forwarded_for"';
```

Une ligne ne dit jamais ce que sont ses champs, donc son dernier champ n'est lu comme `X-Forwarded-For` qu'une fois que vous avez activé **Journaux terminés par X-Forwarded-For**, sur **Journaux d'accès** sous **Plus de paramètres**, et seulement :

- quand le premier champ de la ligne est un proxy auquel vous faites confiance : une ligne d'un client qui a atteint votre serveur web directement est celle de ce client ;
- au format combined, avec exactement un champ entre guillemets après l'agent utilisateur et rien après ;
- quand ce champ vaut `-` ou une liste d'adresses dont la dernière n'a pas de port.

Laissez-le désactivé quand votre format se termine par un autre en-tête qui contient une adresse, comme `X-Real-IP`, ou quand votre serveur web écrit les en-têtes sans échapper leurs guillemets, comme le fait `morgan` d'Express : l'agent utilisateur d'une requête pourrait alors ajouter un champ. Un journal d'accès JSON n'a besoin d'aucun interrupteur, puisque ses champs sont nommés.

#### Votre propre format de journal

Si vos serveurs web placent `X-Forwarded-For` ailleurs qu'en dernier, indiquez leur format : **Format de journal**, sur **Journaux d'accès** sous **Plus de paramètres**. Collez votre `log_format` nginx tel que votre `nginx.conf` l'écrit, ou partez d'un format connu, le format `main` de nginx ou `upstreaminfo` d'ingress-nginx. Par exemple, un format qui journalise après l'en-tête la durée de chaque requête :

```nginx
log_format timed '$remote_addr - $remote_user [$time_local] "$request" '
                 '$status $body_bytes_sent "$http_referer" '
                 '"$http_user_agent" "$http_x_forwarded_for" $request_time';
```

Chaque ligne dans votre format est lue champ par champ : l'adresse qui s'est connectée dans `$remote_addr`, et `X-Forwarded-For` dans `$http_x_forwarded_for`, où que le format le place. Il est lu comme tout `X-Forwarded-For` : seulement quand `$remote_addr` est un proxy de confiance, et en partant de la droite. Aucun autre champ n'est jamais pris pour l'un ou l'autre, et une ligne qui n'est pas dans votre format est lue comme avant, **Journaux terminés par X-Forwarded-For** décidant de son dernier champ.

- nginx échappe les guillemets qu'un client envoie, en `\x22`, donc chaque guillemet d'une ligne appartient à votre format. Une ligne qui a plus de guillemets que votre format, comme en écrit un serveur qui ne les échappe pas (`escape=none`, `morgan` d'Express), n'est pas une ligne de votre format, et rien n'y est lu comme tel.
- **Format de journal** refuse un format dont le `X-Forwarded-For` ou le `$remote_addr` ne peut pas être distingué des champs voisins, comme un en-tête sans guillemets entre deux champs qu'écrit un client, et demande de le mettre entre guillemets, ainsi : `"$http_x_forwarded_for"`.
- `upstreaminfo` d'ingress-nginx ne journalise pas `X-Forwarded-For`, donc le client de chaque ligne est son `$remote_addr`. Si un Application Load Balancer ou un autre proxy HTTP se trouve devant, ajoutez `"$http_x_forwarded_for"` à votre `log-format-upstream` pour lire le client qu'il a transmis. Derrière un Network Load Balancer, qui fait suivre l'en-tête que le client a écrit, ne le faites pas.
- Quand nginx définit lui-même `$remote_addr` à partir de `X-Forwarded-For`, avec son module realip ou `use-forwarded-headers` d'ingress-nginx, il croit quiconque `set_real_ip_from` ou `proxy-real-ip-cidr` désigne, et la valeur par défaut d'ingress-nginx désigne tout le monde. Journalisez l'adresse qui s'est réellement connectée, `$realip_remote_addr`, à côté de `$http_x_forwarded_for` : les Événements de sécurité lisent alors `$realip_remote_addr` comme la connexion, `$remote_addr` seulement comme une déclaration, et décident avec vos proxys de confiance.

Un Propriétaire du projet, un Administrateur du projet ou un Administrateur de la sécurité l'indique, et chaque modification figure dans le journal d'audit du projet.

#### Les journaux propres à HAProxy

Les lignes `option httplog` et `option httpslog` de HAProxy sont lues telles que HAProxy les écrit, y compris derrière l'en-tête syslog que rsyslog ajoute dans `/var/log/haproxy.log`, et n'ont besoin d'aucun **Format de journal** : un format que vous avez indiqué pour vos serveurs web les laisse telles quelles. Chaque événement nomme le client, ce que HAProxy a répondu et la requête, et garde le frontend, le backend et le serveur dans `haproxy.frontend_name`, `haproxy.backend_name` et `haproxy.server_name`.

- HAProxy écrit l'adresse qui s'est connectée à lui. Derrière un équilibreur de charge, faites plutôt écrire le client à HAProxy : acceptez le protocole PROXY de l'équilibreur (`accept-proxy` sur sa ligne `bind`), ou définissez le client à partir du `X-Forwarded-For` de l'équilibreur avec `http-request set-src`, pour les seules connexions de l'équilibreur. Rien de ce qu'une requête transporte, comme un en-tête que HAProxy a capturé, n'est lu comme le client.
- La taille que HAProxy consigne compte les en-têtes : un 200 pour un fichier qui contient des secrets, comme `/.env`, ne dit donc rien de ce qui a été envoyé, et n'est pas un événement. Le journal d'accès du serveur web derrière HAProxy enregistre la taille de ce qu'il a envoyé.

### Masquée par une règle de nettoyage

Une règle d'adresse IP qui efface ou masque vos journaux ou vos traces cache l'adresse d'où vient une attaque avant que les Événements de sécurité ne les lisent. L'événement est tout de même stocké, sans adresse, et partout où il nommerait l'adresse, il dit qu'une règle de masquage l'a cachée :

- Le champ **IP source**, dans le panneau de l'événement, nomme la règle qui l'a cachée quand c'est possible, sous forme de lien vers les **Règles de masquage** des journaux ou des traces. Le filtre à côté affiche chaque événement dont une règle de masquage a caché l'adresse.
- Le champ **IP cible** dit la même chose quand une règle a caché où allait une connexion : la destination d'un pare-feu, ou l'endroit où des données ont été envoyées. Le filtre à côté affiche chaque événement dont une règle de masquage a caché l'adresse cible.
- **Ce qui s'est passé ensuite** dit que la requête venait d'une adresse cachée par une règle de masquage, et **Campagnes** regroupe ces requêtes sur une ligne à part.
- Un dossier dont tous les événements ont perdu leur adresse le dit dans son **Plan de réponse** : au lieu de bloquer l'adresse, il vous demande de la trouver dans les journaux de votre répartiteur de charge ou de votre pare-feu et de la bloquer là, avec **Ouvrir les règles de masquage**.
- La **Vue d'ensemble** nomme la règle qui cache les adresses que lisent les Événements de sécurité, avec **Ouvrir les règles de masquage** aussi.

Une règle qui hache garde l'adresse pour les Événements de sécurité, donc l'événement la nomme, sauf si son jeton a plus de 30 jours ou a été créé avant que les jetons aient une clé : voir [Masquer les données sensibles](/docs/telemetry/drop-filters-and-scrub-rules#masquer-les-données-sensibles). Pour trouver ces événements, recherchez `@oneuptime.request.client_address_hidden:scrub-rule`. Ce que la règle a laissé à la place de l'adresse, comme `[REDACTED]`, se trouve dans `oneuptime.request.client_address_scrubbed`. Pour une destination, recherchez `@oneuptime.target_address_hidden:scrub-rule`.

Une règle de détection qui compte par adresse devrait compter par `principalIp` ou `targetIp`, comme le font les règles de la Bibliothèque de règles : ces champs nomment l'adresse derrière le jeton d'une règle qui hache. Le champ d'adresse propre à un format, comme `openstack.audit.initiator_address` ou `asa.src_ip`, ne contient qu'une adresse que le journal a écrite : il reste donc vide partout où une règle de masquage en a caché une.

Une règle qui efface ou masque un utilisateur le cache de la même façon : là où l'événement nommerait l'utilisateur, **Utilisateur source** ou **Utilisateur cible** dit qu'une règle de masquage l'a caché. Là où les Événements de sécurité lisent un utilisateur, une règle qui hache leur garde l'utilisateur : le `enduser.id` ou le `user.id` d'une requête, l'utilisateur d'un appel d'IA et l'utilisateur que nomme une ligne de journal, comme le principal d'un journal d'audit cloud. Ainsi, l'événement nomme l'utilisateur derrière le jeton, un dossier le concernant nomme le compte, et un playbook peut agir sur lui comme sur tout autre utilisateur. Ce que la règle a laissé se trouve dans `oneuptime.principal_user_hashed_as` ou `oneuptime.target_user_hashed_as`, pour retrouver l'utilisateur dans vos journaux et vos traces, qui ne contiennent que le jeton. Un jeton pour lequel aucun utilisateur n'est gardé, comme un jeton créé avant que les jetons aient une clé, reste l'utilisateur de l'événement : les règles le comptent comme un seul compte, et aucun playbook n'agit sur lui. Un dossier dont tous les événements ont eu leur utilisateur masqué le dit dans son **Plan de réponse** : au lieu de suspendre le compte, il vous demande de le trouver dans les journaux de votre fournisseur d'identité ou de votre propre application, avec **Ouvrir les règles de masquage**.

Le panneau de l'événement le dit sous l'utilisateur qu'il nomme dans **Utilisateur source** et **Utilisateur cible** : « Haché dans vos journaux sous la forme … », ou « Haché dans vos traces sous la forme … » pour un utilisateur lu dans vos traces, où … est le jeton. Le jeton est un lien qui le recherche dans vos journaux ou vos traces, d'un jour avant l'événement à un jour après, dans le champ d'où l'utilisateur a été lu : le corps d'une ligne de journal ou l'un de ses attributs, ou un attribut d'un span, comme `user.id` ou l'utilisateur d'un appel d'IA. Ce champ se trouve dans `oneuptime.principal_user_hashed_field` ou `oneuptime.target_user_hashed_field`. Un utilisateur effacé sur demande affiche **Effacée sur demande** à la place, et l'événement montre son jeton : voir [Effacer une personne](#effacer-une-personne).

## Explorer les événements de sécurité

**Événements** est un explorateur de télémétrie comme ceux des journaux et des traces : un graphique des événements de la fenêtre par gravité, une barre latérale de facettes, la liste, et un panneau avec chaque champ et attribut de l'événement que vous ouvrez. La fenêtre, les filtres et la recherche sont tous dans l'URL, donc une vue filtrée se partage et survit à un rechargement.

### Recherche

La barre de recherche parle le même langage que les autres explorateurs de télémétrie (voir [Syntaxe de recherche](/docs/telemetry/search-syntax)) :

| Syntaxe | Signifie | Exemple |
| --- | --- | --- |
| texte libre | Le message le contient | `failed logon` |
| `"quoted phrase"` | Garder les mots ensemble | `"brute force"` |
| `<field>:<value>` | Un champ typé | `severity:Critical` |
| `@<attribute>:<value>` | Un attribut de la source | `@threat.matched:true` |
| `-<filter>` | Pas ceci | `-severity:Informational` |
| `<field>:(a OR b)` | L'une de ces valeurs | `severity:(High OR Critical)` |
| `<field>:a*` | `*` est n'importe quel texte, `?` un caractère | `host:web-*` |
| `@<attribute>:*` | L'attribut est présent | `@threat.indicator_id:*` |
| `@<attribute>:~text` | L'attribut contient le texte | `@finding_info.title:~ransom` |
| `<field>:%<watchlist>%` | Le champ est sur une [liste de surveillance](#listes-de-surveillance) | `user:%vip_users%` |

Un champ est soit un nom court (`severity`, `class`, `category`, `activity`, `status`, `vendor`, `product`, `rule`, `user`, `host`, `ip`, `targetuser`, `targethost`, `targetip`, `processname`, `commandline`, `parentprocessname`, `observable`, `tactic`, `technique`, `requestoutcome`, `trace`, `session`), soit le nom propre du champ, comme `severityName` ou `principalHost`. Tout autre nom est lu comme un attribut de la source. `observable:<value>` trouve chaque événement qui mentionne une valeur, de quelque côté de l'activité qu'elle se trouve.

### Facettes

La barre latérale compte les événements de la fenêtre par **Source**, **Gravité**, **Résultat de la requête**, **Classe d'événements**, **Catégorie**, **Activité**, **Statut**, **Fournisseur**, **Produit**, **Règle de détection**, **Utilisateur source**, **Hôte source**, **Processus** et **Processus parent**. Cliquez sur une valeur pour ne garder que ses événements, ou sur le signe moins à côté pour les exclure. Cliquez à nouveau pour annuler. Le graphique et chaque comptage décrivent exactement les événements de la liste.

### Ce qui s'est passé ensuite

Un événement lu dans une ligne de journal écrite au sein d'une requête tracée est suivi jusque dans cette requête. Son panneau indique jusqu'où la requête est allée (**Rejeté**, **Application atteinte**, **En erreur** ou **Base de données atteinte**), qui l'a envoyée, et renvoie vers sa trace, son exception, son replay de session et la ligne de journal elle-même. Une ligne de journal, une trace et une exception qui font partie d'une attaque le signalent aussi sur leurs propres pages.

### Un fichier sensible que votre site a servi

Une requête visant un fichier qui contient des secrets, comme `/.env`, `/.git/config`, `/.aws/credentials` ou une copie de `wp-config.php`, est une fuite quand votre site y a répondu par le fichier lui-même : quiconque l'a demandé détient ses mots de passe, ses clés et ses jetons. Une application monopage répond à chaque chemin qu'elle n'a pas par sa propre page et un 200, si bien qu'un 200 seul ne l'indique jamais. OneUptime lit ce que contenait la réponse :

- Un type qui n'est pas une page web, comme `text/plain` ou `application/octet-stream` : le fichier lui-même.
- Une page web, ou du JSON pour un fichier qui n'est pas du JSON : la propre page de votre site.
- Rien dedans : rien n'a été pris.
- Une taille sans type, telle que l'enregistre le journal d'accès d'un serveur web : le fichier lui-même quand aucun autre chemin n'a reçu cette taille et que votre site répond 404 pour les chemins qu'il n'a pas, et la propre page de votre site quand deux chemins différents ont reçu une réponse de la même taille. Une requête sans rien à côté, comme le `/.env` isolé d'un scanner, est jugée d'après ce que votre site a répondu au cours de la dernière journée. Quand rien ne permet de le dire, la requête n'est pas un événement.

Un fichier servi est Critique, et la règle **Sensitive file served** de la Bibliothèque de règles ouvre un dossier à son sujet, avec des étapes pour retirer le fichier et renouveler ce qu'il contient. Chacune de ces requêtes compte aussi pour **Scanning for sensitive files**, y compris celles auxquelles une application monopage a répondu. Une page d'administration que votre site sert, comme celle de WordPress, n'en est jamais une, et un `wp-config.php` que WordPress a exécuté est la propre page de votre site. Les événements de pare-feu de Cloudflare ne disent pas ce que votre serveur d'origine a envoyé : une requête que Cloudflare a laissée passer ne compte donc que comme un scan. Le panneau d'un événement indique ce que votre site a envoyé sous **Ce qui s'est passé ensuite**. Un projet qui avait activé les règles recommandées avant que **Sensitive file served** en fasse partie, et qui exécute toutes les autres, l'a reçue lors de la mise à niveau, et **Vue d'ensemble** le signale.

### Campaigns

**Campagnes** liste chaque adresse qui a envoyé des requêtes d'attaque sur une seule ligne, avec les types d'attaque, les outils et les requêtes qu'elle a envoyés, et combien sont passées. Les adresses dont les requêtes ont atteint votre application viennent en premier. Une ligne que votre liste de blocage contient déjà indique jusqu'à quand elle est bloquée ou soumise à un défi, et nomme la plage ou le réseau qui la contient.

Pour bloquer plusieurs attaquants à la fois, sélectionnez leurs lignes et cliquez sur **Bloquer des adresses**. Une seule boîte de dialogue liste chaque adresse qu'elle bloque et chaque adresse qu'elle exclut, avec la raison : déjà bloquée, l'une des vôtres ou une adresse protégée, une adresse qu'un utilisateur connecté a utilisée au cours des 30 derniers jours, ou une adresse que OneUptime n'a pas pu vérifier. Elle bloque pendant 24 heures sauf si vous choisissez une autre durée, ou soumet à un défi avec **Défi à la place**, et chaque blocage rejoint votre [liste de blocage](/docs/telemetry/security-cases#liste-de-blocage) en votre nom.

**Regrouper par réseau** place les adresses d'un même réseau sur une seule ligne : par son ASN quand les événements de votre connexion [Cloudflare](/docs/integrations/cloudflare) en nomment un, et sinon par son /24 en IPv4 ou son /48 en IPv6. La ligne d'un ASN liste les plages depuis lesquelles ses adresses ont envoyé des requêtes. **Soumettre ce réseau à un défi** indique ce qu'il va faire, où et pendant combien de temps avant de le faire : 24 heures sauf si vous choisissez une autre durée, et l'échelon suivant de l'échelle pour un réseau déjà soumis à un défi. Cloudflare garde une plage dans sa liste de défis, et un ASN sous forme d'IP Access Rule, que chaque forfait possède. **Voir les requêtes** sur la ligne d'un réseau ouvre ce qu'il a envoyé dans **Événements** : pour un ASN, par l'ASN que portent ses événements Cloudflare, et pour une plage, sous forme de recherche de ses adresses, comme `ip:203.0.113.*`, que vous pouvez modifier.

- Un réseau qui contient une adresse qu'un utilisateur connecté a utilisée au cours des 30 derniers jours, ou l'une des vôtres, n'est jamais soumis à un défi, et la boîte de dialogue nomme qui ou quoi.
- Une plage plus large qu'un /24 (un /48 en IPv6), et un ASN entier, demandent un Administrateur de la sécurité, un Administrateur du projet ou un Propriétaire du projet. La ligne d'un ASN propose aussi chacune de ses plages, que toute personne qui peut bloquer peut soumettre à un défi.
- Quand OneUptime ne peut pas savoir qui utilise un réseau, parce que c'est un ASN entier ou qu'une règle de masquage cache les adresses des clients, seul un Administrateur de la sécurité, un Administrateur du projet ou un Propriétaire du projet peut le soumettre à un défi, après avoir coché qu'il le sait.
- Rien n'est bloqué ni soumis à un défi tant que les Événements de sécurité sont désactivés sur le serveur.

### Corréler

**Corréler** dessine les événements autour d'un hôte, d'un utilisateur ou d'une adresse IP : leurs classes d'événements autour de ce que vous avez cherché, marquées par leur pire gravité, et les autres valeurs vues dans les mêmes événements sur l'anneau extérieur. Cliquez sur une classe pour lister ses événements, ou sur une valeur pour corréler ensuite sur elle. Chaque observable du panneau d'un événement dans **Événements** ouvre **Corréler** sur lui.

## Chasses

Une chasse est une recherche sur vos événements de sécurité enregistrée sous un nom : le texte de la barre de recherche, les filtres de la barre latérale et jusqu'où elle remonte. Rouvrez-la en un clic, exécutez-la selon une planification qui prévient des personnes quand elle trouve quelque chose, et conservez sur un dossier les événements qu'elle trouve.

### Enregistrer une recherche comme chasse

Sur **Événements**, recherchez et filtrez jusqu'à ce que la liste montre ce que vous cherchez, puis ouvrez **Chasses** dans la barre d'outils et choisissez **Enregistrer comme chasse**. Nommez-la, choisissez si elle s'exécute selon une planification, et sa page s'ouvre. **Événements → Chasses** liste les chasses du projet, chacune avec sa recherche, sa fréquence, qui elle prévient et ce que sa dernière exécution a trouvé ; **Créer : Chasse** y prend la recherche telle que vous la taperiez sur **Événements**. Un projet conserve jusqu'à 200 chasses. Une recherche peut lire une [liste de surveillance](#listes-de-surveillance), comme le fait `user:%vip_users%`, et une chasse qui lit une liste que le projet n'a pas est refusée à l'enregistrement.

La page d'une chasse est sa recherche, ouverte dans l'explorateur des événements. Modifiez-y la recherche ou les filtres, et l'en-tête de la chasse propose **Enregistrer les modifications** et **Abandonner les modifications**. **Modifier** change son nom, sa recherche, jusqu'où elle remonte, sa planification et qui elle prévient, et **Supprimer la chasse** se trouve dans son menu. À partir de Membre de la sécurité, on peut enregistrer, modifier et supprimer des chasses, et un Lecteur de la sécurité peut les ouvrir.

Une chasse enregistrée avec des filtres de la barre latérale d'Événements les affiche dans **Modifier** sous **Filtres**, comme Événements les dessine, chacun avec un x pour le retirer. Ajoutez des filtres sur la page de la chasse, depuis la barre latérale.

### Partir de la bibliothèque de chasses

**Événements → Bibliothèque de chasses** liste des chasses prêtes à l'emploi pour ce que les équipes de sécurité cherchent le plus, comme les connexions échouées, PowerShell encodé, le compte root AWS et les shells ouverts dans des pods Kubernetes. Chacune montre ce qu'elle trouve, sa recherche telle que vous la taperiez sur **Événements**, et si les événements qu'elle lit arrivent, comme le fait la **Bibliothèque de règles** pour ses règles. Filtrez-les par **Catégorie de chasse**, **Données** et **Statut**, ou recherchez-les.

**Essayer** ouvre la recherche sur **Événements**, sur la fenêtre de la chasse, et n'enregistre rien. **Ajouter** l'enregistre aussitôt comme l'une des chasses du projet, nommée et décrite dans votre langue et non planifiée, comme toute nouvelle chasse. Elle indique ensuite **Ajouté**, et **Ouvrir** l'ouvre, où vous pouvez lui donner une planification.

### Exécuter une chasse selon une planification

| Planification | S'exécute |
| --- | --- |
| **Non planifiée** | Seulement quand vous l'ouvrez |
| **Chaque heure**, **Toutes les 6 heures**, **Chaque jour**, **Chaque semaine** | D'elle-même, à cette fréquence |

Une chasse planifiée prévient les personnes et les équipes que vous choisissez sous **Notifier** : au moins une, et 50 au plus en tout. Chaque exécution :

- lit les événements arrivés après l'exécution précédente, jusqu'à il y a deux minutes, quel que soit le moment où ils se sont produits, si bien que chaque événement est parcouru une fois, même celui qui arrive en retard. La première exécution lit à partir du moment où la planification a été définie ou la recherche modifiée pour la dernière fois, et après une panne une exécution rattrape au plus un jour de plus que son intervalle. Un événement qui arrive plus d'un jour après s'être produit est stocké et consultable, mais aucune exécution ne le compte.
- compte les événements que sa recherche y trouve, exactement comme **Événements** les listerait, en ne lisant que ce que peut lire la personne sous laquelle elle s'exécute.
- quand elle trouve des événements, prévient les personnes que la chasse nomme, et les membres des équipes qu'elle nomme, qui peuvent lire les chasses et les événements de sécurité.

Une exécution n'ouvre aucun dossier et ne déclenche aucune alerte : écrivez ce qui doit ouvrir des dossiers comme une [règle de détection](#règles-de-détection). Une exécution dont la recherche prend trop de temps, ou qui ne peut pas lire les événements, en donne la raison sur la chasse et est retentée dans l'heure, à partir de là où elle s'est arrêtée.

Une chasse planifiée s'exécute sous la personne qui a défini sa planification, modifié sa recherche ou l'a enregistrée avec **Modifier** en dernier. Une clé d'API ne peut pas définir de planification. Quand cette personne quitte le projet ou ne peut plus lire les événements de sécurité, la chasse le signale : ouvrez **Modifier** et enregistrez-la pour qu'elle s'exécute sous votre nom.

### Historique des exécutions

Chaque exécution planifiée est conservée 90 jours. **Historique des exécutions**, au bout de la ligne qui dit ce que les exécutions d'une chasse ont trouvé, les liste de la plus récente à la plus ancienne : quand chacune s'est exécutée et quand sont arrivés les événements qu'elle a parcourus, puis combien elle en a trouvé, avec **Les afficher** pour ouvrir exactement ces événements sur la page de la chasse ; qu'elle n'a rien trouvé ; ou pourquoi elle n'a pas pu s'exécuter. Quiconque peut ouvrir une chasse peut lire ses exécutions.

### Qui est prévenu

La notification **Une chasse a trouvé des événements de sécurité** nomme la chasse et sa recherche, le nombre d'événements trouvés par son exécution et quand ils sont arrivés, dans votre fuseau horaire et au format de l'heure que vous avez choisi dans [votre profil](/docs/introduction/your-account#modifier-vos-informations), et renvoie vers la page de la chasse sur exactement ces événements : le filtre **Arrivés** sur la journée qui les précède, que vous pouvez retirer pour voir tout le reste de cette période ; aucun mot d'un événement n'y figure. Tout le monde la reçoit par e-mail et push, et choisit ses canaux sous **Paramètres utilisateur → Paramètres de notification**. Comme les autres e-mails de routine, elle peut être retenue dans un [récapitulatif d'e-mails](/docs/emails/notification-rollup).

Pour publier dans Slack, Microsoft Teams, Mattermost ou Matrix ce que trouvent les chasses, ajoutez une règle à **Règles des chasses** sous **Produits → Événements de sécurité → Espace de travail → Slack** (ou **Microsoft Teams**, **Mattermost** ou **Matrix**), sous les règles qui publient les [dossiers de sécurité](/docs/telemetry/security-cases#publier-dans-des-canaux-slack-microsoft-teams-mattermost-et-matrix). Une règle nomme les canaux où publier (et, dans Microsoft Teams, les conversations) et, si vous le souhaitez, les chasses auxquelles elle s'applique, par **Nom de la chasse** : un nom qui est votre texte, le contient, commence par lui ou se termine par lui. Chaque fois qu'une exécution planifiée trouve des événements, elle publie la chasse, sa recherche, combien d'événements et quand, avec un lien vers eux, et aucun des mots propres à un événement. Une règle de chasse est mise en place par un rôle qui peut configurer des playbooks de sécurité, comme Propriétaire du projet, Administrateur du projet ou Administrateur de la sécurité.

### Conserver des événements sur un dossier

Sélectionnez des événements sur **Événements** ou sur la page d'une chasse et choisissez **Actions groupées → Ajouter au dossier**, ou ouvrez un événement et choisissez **Ajouter au dossier**. Choisissez un dossier ouvert par son numéro ou son titre. Jusqu'à 100 événements à la fois.

OneUptime relit chaque événement en votre nom et le conserve tel qu'il était sur la page **Preuves** du dossier, si bien que le dossier le montre encore une fois la durée de conservation de l'événement dépassée. Un événement que vous ne pouvez pas lire n'est pas conservé, et un événement que le dossier conserve déjà est laissé tel quel. Un événement trouvé par une chasse nomme la chasse, et **Voir l'événement** l'ouvre tel qu'il a été conservé.

Les chasses ont la même API REST que le reste de OneUptime, sous `/security-hunt`, et `POST /security-case-evidence/add-events` conserve des événements sur un dossier. Les exécutions d'une chasse se lisent sous `/security-hunt-run`. Voir la [référence de l'API](/docs/api-reference/api-reference).

## Règles de détection

Une règle de détection est une règle [Sigma](https://sigmahq.io/), un format YAML ouvert pour décrire une activité suspecte, que OneUptime exécute selon un calendrier sur vos événements, ou sur chaque événement dès son arrivée. Quand elle correspond, elle ouvre un [dossier](/docs/telemetry/security-cases) ou s'y ajoute, ouvre une alerte, éventuellement un incident, et écrit un Detection Finding dans les événements. La **Bibliothèque de règles** propose des règles prêtes à l'emploi pour démarrer.

```mermaid title="Comment une règle de détection se déclenche"
flowchart TB
    tick["Chaque minute : règles<br/>dont l'intervalle est échu"] --> query["Événements depuis la<br/>dernière exécution"]
    query --> count["Comptés par valeur du<br/>champ de regroupement"]
    count --> check{"Le comptage atteint<br/>le seuil ?"}
    check -->|"Oui"| fire["Un dossier, une alerte,<br/>un incident optionnel<br/>et un Detection Finding"]
    check -->|"Non"| wait["Rien, jusqu'à<br/>la prochaine exécution"]
```

### Créer une règle

:::steps
1. Ouvrez **Produits → Événements de sécurité → Détections → Règles de détection** et cliquez sur **Créer : Règle de détection**.
2. Dans **Règle Sigma**, collez le YAML de la règle dans **Règle Sigma (YAML)**. Il est analysé à l'enregistrement, donc une erreur s'affiche dans le formulaire.
3. Le **Nom** se remplit avec le `title` de la règle : remplacez-le pour l'appeler autrement. Une nouvelle règle s'exécute ; **Activé** se trouve dans son formulaire de modification.
4. Dans **En cas de correspondance**, laissez **Ouvrir un dossier en cas de correspondance** activé pour regrouper ses correspondances en dossiers, selon la valeur par laquelle la règle regroupe.
5. Sous **Alertes et incidents**, choisissez ce qu'une correspondance déclenche d'autre : **Créer une alerte** (par défaut), **Déclarer un incident**, **Les deux** ou **Aucun des deux**, avec une **Gravité de l'alerte** ou une **Gravité de l'incident** optionnelle.
6. **Plus de champs** contient la **Description**, **Écrire un Detection Finding en cas de correspondance** (activé), **Exécuter en temps réel** (désactivé), la façon de compter les correspondances, et les **Étapes de réponse** : que faire quand la règle ouvre un dossier, chaque étape sous la partie de votre choix du Plan de réponse du dossier, 10 au plus. Faites glisser une étape par sa poignée, ou utilisez **Monter** et **Descendre** : le plan du dossier montre les étapes de chaque partie dans l'ordre que vous leur donnez. Voir [Paramètres d'évaluation](#paramètres-dévaluation).
:::

Une première règle, qui correspond aux échecs de connexion venant de l'extérieur de `10.x.x.x` :

```yaml title="failed-logon-burst.yml"
title: Failed logon burst
description: Repeated authentication failures from one source.
level: high
tags:
  - attack.t1110
  - attack.ta0006
detection:
  selection:
    className: Authentication
    statusName: Failure
  filter_internal:
    principalIp|startswith: '10.'
  condition: selection and not filter_internal
```

### Ce qu'une règle peut exprimer

OneUptime exécute le noyau booléen de Sigma :

- Les sélections sont des tables de champs (chaque champ doit correspondre ; une liste de valeurs correspond à l'une d'elles) ou des listes de mots-clés, qui correspondent n'importe où dans le message.
- Les conditions combinent des sélections avec `and`, `or`, `not` et des parenthèses, ou avec `1 of selection_*`, `all of selection_*`, `any of them` et `all of them`.
- Modificateurs de champ : `contains`, `startswith`, `endswith`, `all`, `re`, `cased`, `gt`, `gte`, `lt`, `lte`, `cidr`, `exists`, `windash` et `expand`, qui lit une [liste de surveillance](#listes-de-surveillance). Le texte est comparé sans tenir compte de la casse, sauf si vous ajoutez `cased`. Un champ qui contient plusieurs valeurs, comme `observables`, correspond quand l'une d'elles correspond.
- Un champ est un champ typé (`principalUser`), une graphie Sigma courante de l'un d'eux (`CommandLine`, `src_ip`, `Hostname`) ou n'importe quelle clé d'attribut, écrite comme dans l'événement (`threat.matched`).
- `Image` et `CommandLine` lisent le processus dont parle l'événement, celui qui a été lancé lors d'un lancement de processus (`processPath`, `processCommandLine`), et `ParentImage` et `ParentCommandLine` le processus qui l'a lancé (`parentProcessPath`, `parentProcessCommandLine`). `principalProcess` est le processus qui a agi, c'est-à-dire le parent lors d'un lancement.
- `level` fixe la gravité : `informational`, `low`, `medium`, `high` ou `critical`, et `medium` s'il manque. Les ID ATT&CK dans `tags` (`attack.t1110`, `attack.ta0006`) remplissent les champs MITRE du constat.

Les agrégations comme `| count() by principalIp > 5` sont refusées à l'enregistrement : utilisez plutôt une [règle de corrélation](#règles-de-corrélation), ou **Champ de regroupement** et **Seuil de nombre de correspondances**. `logsource` est purement informatif et ne restreint rien : placez ce filtre dans une sélection, comme `className: Authentication`. Un `timeframe` est ignoré, car l'intervalle de la règle fixe sa fenêtre.

### Règles de corrélation

Une [corrélation Sigma](https://sigmahq.io/docs/meta/correlations.html) se déclenche sur plusieurs événements ensemble plutôt que sur un seul. Collez-la dans **Règle Sigma (YAML)** avec les règles qu'elle lit, sous forme de documents YAML séparés par `---`, ou nommez des règles que le projet a déjà par leur `name` ou leur `id` Sigma. La **Bibliothèque de règles** en propose des prêtes à l'emploi, comme des échecs de connexion suivis d'une réussite.

| Type | Se déclenche quand | Affiché comme |
| --- | --- | --- |
| `event_count` | Un groupe atteint un nombre d'événements dans le `timespan` | Nombre d'événements |
| `value_count` | Un groupe présente un nombre de valeurs différentes d'un champ dans le `timespan` | Valeurs distinctes |
| `temporal` | Chaque règle correspond pour le même groupe dans le `timespan`, dans n'importe quel ordre | Événements ensemble |
| `temporal_ordered` | Les règles correspondent dans leur ordre pour le même groupe dans le `timespan` | Sequence |
| `new_value` | Un groupe présente une valeur d'un champ qu'il n'a pas présentée dans le `timespan` | Vu pour la première fois |

```yaml title="failed-then-success.yml"
title: Failed sign-ins, then a success from the same address
level: high
correlation:
  type: temporal_ordered
  rules:
    - failed_sign_ins
    - successful_sign_in
  group-by:
    - principalIp
  timespan: 10m
---
title: Five failed sign-ins
name: failed_sign_ins
correlation:
  type: event_count
  rules:
    - failed_sign_in
  group-by:
    - principalIp
  timespan: 10m
  condition:
    gte: 5
---
title: Failed sign-in
name: failed_sign_in
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection
---
title: Successful sign-in
name: successful_sign_in
detection:
  selection:
    className: Authentication
    statusName: Success
  condition: selection
```

- Un groupe est la valeur des champs de `group-by`, comme une adresse. Les comptes sont glissants : une rafale que deux exécutions se partagent est quand même comptée en entier dans son `timespan`, qui dure au plus 24 heures.
- `new_value` est un type propre à OneUptime, car Sigma n'a pas de corrélation « vu pour la première fois » : il compare avec jusqu'à 30 jours d'historique. `value_sum`, `value_avg`, `value_percentile` et `value_median` sont refusés à l'enregistrement.
- La colonne **Type** de **Règles de détection** nomme le genre de chaque règle, et le formulaire dit en une phrase ce que la règle recherche.

### Paramètres d'évaluation

| Champ | Ce qu'il fait |
| --- | --- |
| **Intervalle d'évaluation (minutes)** | La fréquence d'exécution de la règle : des minutes entières, de 1 à 1440. Le formulaire d'une nouvelle règle commence à 5. En temps réel, la durée des fenêtres que lit une règle qui compte. |
| **Exécuter en temps réel** | Désactivé sur une nouvelle règle. Activé, la règle vérifie chaque événement à son arrivée au lieu de le faire à chaque intervalle ; voir [Règles en temps réel](#règles-en-temps-réel). |
| **Champ de regroupement** | Facultatif. Les correspondances qui partagent la valeur de ce champ, comme `principalHost`, sont comptées, alertées et dédupliquées ensemble : une alerte par hôte au lieu de centaines. |
| **Champ de comptage distinct** | Facultatif. Compter les valeurs différentes de ce champ au lieu des événements correspondants. Les valeurs vides ne comptent pas. |
| **Seuil de nombre de correspondances** | Un groupe ne se déclenche que lorsque son comptage atteint ce nombre en une fenêtre de l'intervalle de la règle : de 1 à 1000000, et 1 se déclenche à la moindre correspondance. |

Le regroupement et le comptage distinct prennent les mêmes noms de champs que la règle. Avec eux, le seuil dit « autant, de la même chose, en une fenêtre », sans moniteur par-dessus :

| Objectif | Champ de regroupement | Champ de comptage distinct | Seuil |
| --- | --- | --- | --- |
| Alerter à chaque correspondance | Vide | Vide | 1 |
| Une alerte par hôte | `principalHost` | Vide | 1 |
| Force brute : 5 échecs de connexion depuis une IP | `principalIp` | Vide | 5 |
| Password spraying : une IP qui échoue sur 5 comptes différents | `principalIp` | `principalUser` | 5 |
| Scan de ports : une IP qui atteint 20 ports différents | `principalIp` | `targetPort` | 20 |

Une règle avec un **Champ de regroupement** qui a besoin de plus d'un événement dans un groupe, par un seuil supérieur à 1 ou un **Champ de comptage distinct**, laisse de côté les événements qui n'ont pas de valeur pour son champ : comptés, ils s'additionneraient tous en une seule valeur, chaque échec de connexion sans adresse en une seule adresse IP. Une règle qui se déclenche sur chaque événement continue de se déclencher pour eux. **Règles de détection** indique sous le nom d'une règle combien d'événements correspondants du dernier jour elle n'a pas pu compter, et la ligne ouvre la raison : combien n'avaient pas de valeur, et combien d'entre eux une règle de masquage a cachés, avec **Ouvrir les règles de masquage**. Une règle qui n'a rien pu compter de ce qu'elle a trouvé ne peut pas se déclencher, et son **Statut** indique **Attention requise**. **Exécuter sur les événements passés** dit la même chose pour la période qu'il lit.

### Quand une règle s'exécute

OneUptime vérifie chaque minute quelles règles activées ont dépassé leur intervalle depuis leur dernière exécution. Chaque exécution lit les événements arrivés dans OneUptime entre l'exécution précédente et il y a deux minutes, quel que soit le moment où ils se sont produits, puis avance. Ces deux minutes laissent le temps aux événements encore en cours d'écriture :

- Une règle qui compte et une corrélation comptent dans des fenêtres aussi longues que l'intervalle, bout à bout sur l'horloge : avec un intervalle de 10 minutes, des échecs à 09:58 et à 10:01 tombent dans des fenêtres différentes et sont comptés séparément, donc gardez une marge en choisissant un seuil.
- Après une interruption, comme une panne du worker ou une règle réactivée, l'exécution suivante couvre toute l'interruption, jusqu'aux 24 dernières heures.
- Tant que des événements arrivés attendent d'être stockés, par exemple quand ClickHouse n'accepte pas de nouvelles données, les règles ne lisent que ce qui est arrivé avant le plus ancien d'entre eux, et reprennent de là une fois qu'il est stocké : aucun n'est manqué. Elles attendent jusqu'à une heure un serveur en retard quand un autre stocke, et jusqu'à un jour quand aucun ne le fait. Ensuite elles continuent, et la **Dernière erreur** de la règle indique pendant un jour quelle période n'a pas été entièrement lue. Les vérifications de threat intel, les chasses, le transfert et les vérifications de vos journaux, traces et flux réseau attendent de la même façon.
- Une exécution qui échoue, par exemple parce qu'elle prend trop de temps ou ne peut pas écrire un dossier, une alerte ou un incident, laisse la règle là où elle en était : son **Statut** indique **Échec de l'exécution**, et elle est relancée à son prochain intervalle, ou dans l'heure si celui-ci est plus long. L'exécution qui réussit lit tout ce qui est arrivé depuis la dernière qui a réussi, si ancienne soit-elle, une journée à la fois. Chaque correspondance ouvre son dossier, son alerte et son incident une seule fois, même si son exécution est refaite plusieurs fois. Ce qui ne peut toujours pas être écrit après trois exécutions ou plus est abandonné pour que la règle continue, et sa **Dernière erreur** indique pendant un jour ce qui manque.
- Un événement qui arrive en retard est quand même lu, une fois, par l'exécution suivante, et compté dans la fenêtre où il s'est produit : un groupe se déclenche quand sa fenêtre atteint le comptage, et au plus une fois par fenêtre. Un événement qui arrive plus d'un jour après s'être produit est stocké et consultable, mais les exécutions de la règle ne le lisent pas ; **Exécuter sur les événements passés** le fait. C'est voulu, pour qu'un import d'historique n'ouvre pas d'alertes sur le passé : quand des événements sont arrivés aussi tard au cours des 7 derniers jours, une notice au-dessus des règles indique combien, de quelles sources et quand ils se sont produits, et ouvre **Exécuter sur les événements passés** sur cette période.
- Chaque groupe qui atteint le seuil devient un Detection Finding, jusqu'à 10 000 par exécution. Des alertes, des incidents et des dossiers s'ouvrent pour les 100 aux comptages les plus élevés ; les autres partagent un dossier sur la règle, et la **Dernière erreur** de la règle indique combien de groupes ont correspondu.

### Règles en temps réel

Toute règle, sauf une avec le modificateur `re`, peut s'exécuter en temps réel au lieu de suivre son intervalle : activez **Exécuter en temps réel**, sous **Plus de champs** à l'étape **En cas de correspondance**. Chaque événement que OneUptime reçoit, de toute source, est alors vérifié par la règle dès son arrivée :

- Une règle qui se déclenche sur un seul événement, avec un **Seuil de nombre de correspondances** de 1 et sans **Champ de comptage distinct**, ouvre son dossier, son alerte et son résultat en quelques secondes à chaque correspondance, et n'a pas d'intervalle.
- Une règle qui compte et une corrélation comptent dans les fenêtres que lit leur calendrier : bout à bout sur l'horloge, chacune aussi longue que l'**Intervalle d'évaluation (minutes)**. Un groupe se déclenche dès que sa fenêtre atteint le comptage, même quand l'événement qui le complète arrive en retard, et au plus une fois par fenêtre, si bien qu'une rafale qui continue se déclenche à nouveau dans la suivante. Le `timespan` d'une corrélation continue de glisser d'une fenêtre à l'autre.
- Un projet exécute au plus 50 règles en temps réel, puisque chaque événement est vérifié par chacune.
- Dans **Règles de détection**, le **Statut** d'une règle en temps réel indique **Temps réel**, tout comme sa colonne d'intervalle, après l'intervalle pour une règle qui compte. Une vérification qui échoue, ou ne peut pas écrire ce qu'elle a trouvé, apparaît dans sa **Dernière erreur**, comme pour une exécution, et est relancée pendant environ 40 minutes.
- Une fois activée, la règle lit d'abord ce qui est arrivé depuis sa dernière exécution, si bien que rien ne passe entre son calendrier et le temps réel. Désactivée, elle revient à son intervalle, à partir de deux minutes plus tôt.
- Désactivée puis réactivée, une règle en temps réel lit d'abord la période où elle était arrêtée, jusqu'aux dernières 24 heures, comme le fait une règle planifiée.
- Les exceptions et les listes de surveillance s'y appliquent comme à toute règle, et **Exécuter sur les événements passés** la lit comme n'importe quelle autre.

### Gravité

Le `level` d'une règle est la gravité de ses constats : `informational`, `low`, `medium`, `high` et `critical` deviennent Informational, Low, Medium, High et Critical. Ses alertes et incidents prennent l'une des gravités de votre projet, dans cet ordre :

1. La **Gravité de l'alerte** (ou **Gravité de l'incident**) de la règle, si elle est réglée.
2. Votre gravité nommée d'après le niveau, comme High, quelle que soit la casse.
3. Par rang : les règles `critical` et `high` prennent votre gravité la plus élevée, les autres la plus basse.

> [!TIP]
> Nommez vos gravités d'alerte comme les niveaux Sigma (Critical, High, Medium, Low, Informational), et chaque règle tombe sur la bonne sans réglage par règle.

### Alertes et constats

Chaque groupe déclenché ouvre une alerte intitulée `[Detection] <rule name> — <group value>`, ou `[Detection] <rule name>` pour une règle sans champ de regroupement. Tant qu'elle est ouverte, d'autres correspondances de ce groupe n'en ouvrent pas d'autre. Une règle ne voit que des correspondances et ne peut pas savoir qu'une attaque a cessé, donc ses alertes restent ouvertes jusqu'à ce que quelqu'un les résolve.

Un Detection Finding est un événement de sécurité de classe `Detection Finding` (classe OCSF 2004) du produit `OneUptime Detections`, avec les tags MITRE de la règle, la valeur du groupe en premier dans `observables`, et ces attributs :

| Attribut | Valeur |
| --- | --- |
| `oneuptime.detection.rule_id` | L'ID de la règle qui s'est déclenchée |
| `oneuptime.detection.rule_name` | Le nom de la règle |
| `oneuptime.detection.match_count` | Combien d'événements se trouvent derrière le constat |
| `oneuptime.detection.distinct_count` | Combien de valeurs différentes se trouvent derrière, pour une règle avec comptage distinct |
| `oneuptime.detection.group_value` | La valeur du groupe, pour une règle avec champ de regroupement |
| `oneuptime.detection.sigma_id` | L'`id` propre de la règle Sigma |

Les constats sont des événements ordinaires : recherchez-les dans **Événements** et pivotez dessus dans **Corréler**. Pour essayer une nouvelle règle sans bruit, désactivez toutes les actions sauf le constat jusqu'à ce que vous lui fassiez confiance.

### Exceptions

Une exception est une chose qu'une règle ignore parce que vous vous y attendez, comme un scanner de vulnérabilités, une tâche de sauvegarde nocturne ou un test d'intrusion planifié. Elle fait taire la règle pour cette seule chose sans la désactiver, et les autres correspondances de la règle se déclenchent toujours. Chaque exception est listée sous **Produits → Événements de sécurité → Détections → Exceptions de règle** : ajoutez-en une là avec **Ajouter : Exception de règle**, avec **Ajouter une exception** dans la ligne d'une règle, ou avec **Ajouter une exception** dans la ligne d'une détection d'un dossier, qui part de la règle de la détection et de ce pour quoi elle s'est déclenchée.

| Ce que la règle ignore | Ce qui correspond |
| --- | --- |
| **Une entité** | Un utilisateur, un hôte ou une adresse IP, partout où un événement le nomme : comme celui qui agit (`principalUser`, `principalHost`, `principalIp`), comme celui qui subit l'action (`targetUser`, `targetHost`, `targetIp`), ou parmi ses `observables` |
| **Une valeur** | La valeur d'un champ, le champ nommé comme une règle le nomme : `processName`, `principalUser` ou une clé d'attribut comme `http.user_agent` |
| **Une fenêtre de temps** | Chaque événement de **Commence le** à **Se termine le**, à 30 jours d'écart au plus |

- Les valeurs correspondent quelle que soit la casse, et `*` remplace n'importe quelle suite de caractères : `svc-*` ignore chaque compte de service, et `*.lab.example.com` chaque hôte d'un domaine. Une adresse IP peut être une plage, comme `10.20.0.0/16`. Une valeur faite seulement de `*` est refusée : pour arrêter une règle, désactivez-la.
- Les événements du propre journal d'audit de OneUptime nomment une clé d'API de projet dans `principalUser` par `api-key:` suivi de son ID : deux clés portant le même nom sont donc deux acteurs, et aucun playbook ne propose une clé comme un utilisateur à suspendre. Le nom de la clé reste dans le message de l'événement et dans `audit.api_key_name`. Une exception pour le nom d'une clé, comme utilisateur ou comme valeur de `principalUser`, ignore toujours chaque clé de ce nom, et une exception pour `api-key:` suivi de l'ID de la clé n'ignore que cette clé.
- Chaque exception dit pourquoi dans son **Motif**, que voit quiconque lit la liste, et garde qui l'a ajoutée et quand. Une entité ou une valeur peut avoir une date dans **Expire le**, après laquelle la règle la voit de nouveau ; une fenêtre de temps se termine d'elle-même.
- **Statut** dit où chacune en est : **Actif**, **À venir** pour une fenêtre qui n'a pas commencé, **Expiré** ou **Terminé**. Sous le nom d'une règle dans **Règles de détection**, une ligne compte ses exceptions actives, et **Voir les exceptions** dans la ligne de la règle ouvre la liste filtrée sur elle.
- Les événements ignorés sont écartés avant que la règle ne compte quoi que ce soit : ils ne comptent jamais pour son **Seuil de nombre de correspondances** et n'ouvrent ni dossier, ni alerte, ni incident, ni constat. Les exceptions s'appliquent à chaque exécution de la règle, corrélations comprises, et à **Exécuter sur les événements passés**, mais jamais à une attaque de test, qui vérifie que les événements arrivent.
- Une règle a au plus 100 exceptions. Quiconque peut modifier les règles de détection les ajoute, les modifie et les supprime, chaque rôle Security peut les lire, et chaque changement est gardé dans le journal d'audit du projet.

### Listes de surveillance

Une liste de surveillance est une liste que votre équipe tient une seule fois et que toute règle peut lire, comme les utilisateurs VIP, les hôtes critiques, les hachages de fichiers malveillants connus ou les adresses depuis lesquelles les administrateurs peuvent se connecter. Chaque liste se trouve sous **Produits → Événements de sécurité → Détections → Listes de surveillance** : créez-en une avec **Créer : Liste de surveillance**, qui demande son nom et ce qu'elle contient, ou ajoutez une liste courante depuis **Commencer par une liste courante**. La page d'une liste montre ses valeurs, et **Utiliser cette liste** donne une sélection qui lit la liste, à copier dans une règle, et la recherche qui la lit sur **Événements** ou dans une chasse.

Une règle lit une liste avec `expand` et le nom de la liste entre deux signes `%`. Cette règle se déclenche quand un administrateur se connecte depuis une adresse qui n'est pas sur la liste autorisée :

```yaml title="admin-sign-in-from-outside.yml"
title: Admin sign-in from outside the allowed addresses
detection:
  admin_sign_in:
    className: Authentication
    principalUser|expand: '%admins%'
  allowed:
    principalIp|expand: '%admin_addresses%'
  condition: admin_sign_in and not allowed
level: high
```

- Une liste contient des utilisateurs, des hôtes, des adresses IP, des hachages de fichiers, des domaines, des URL, des processus ou d'autres valeurs, choisis à sa création. Une valeur correspond quelle que soit la casse, et `*` remplace n'importe quelle suite de caractères : `svc-*` correspond à chaque compte de service. Une liste d'adresses IP accepte aussi des plages, comme `10.20.0.0/16`, et une liste de hachages de fichiers des hachages MD5, SHA-1, SHA-256 et SHA-512.
- Ajoutez les valeurs une à une avec **Ajouter : Valeur**, ou plusieurs à la fois avec **Importer des valeurs** : collez-les, ou choisissez un fichier `.txt` ou `.csv`, une valeur par ligne, avec une note facultative après une virgule. **Ajouter à la liste** garde les valeurs déjà présentes, et **Remplacer la liste** retire celles que l'import ne contient pas.
- Une valeur peut avoir un **Expire le** : dès lors, aucune règle, aucun moniteur, aucune chasse ni aucune recherche ne la lit, et OneUptime la retire de la liste dans la minute. Laissée vide, elle reste jusqu'à ce que quelqu'un la retire.
- **Exporter les valeurs** télécharge les valeurs d'une liste dans un fichier CSV aux colonnes `value`, `note` et `expires`, que **Importer des valeurs** relit. Un fichier dont la première ligne nomme ces colonnes donne à chaque valeur sa note et sa date d'expiration : une date comme `2026-12-31`, ou une date et une heure en UTC.
- Une liste peut plutôt être lue depuis un fichier à une adresse https, de nouveau **Chaque heure**, **Toutes les 6 heures** ou **Chaque jour** : choisissez **Un fichier à une adresse** sous **Plus de champs** en la créant. Chaque lecture fait de la liste ce que contient le fichier, lu comme un import le lit. Une lecture qui échoue ne change aucune valeur et la page de la liste dit pourquoi, et **Lire maintenant** la lit tout de suite.
- Au lieu de tenir des valeurs, une liste d'adresses IP, de hachages de fichiers, de domaines ou d'URL peut suivre un flux de renseignements sur les menaces : ses valeurs sont alors les indicateurs actifs du flux qui sont du type de la liste, tenus à jour à chaque lecture du flux.
- `expand` s'emploie seul, car les valeurs de la liste disent comment elles correspondent. Un champ qui contient plusieurs valeurs, comme `observables`, correspond quand l'une d'elles est sur la liste. **Lue par** nomme les règles, les moniteurs d'événements de sécurité et les chasses qui lisent chaque liste, et sous le YAML d'une règle, son formulaire nomme les listes que la règle lit.
- Une règle nomme une liste quelle que soit la casse. Une règle, un moniteur ou une chasse qui nomme une liste que le projet n'a pas est refusé à l'enregistrement, et une liste que l'un d'eux lit ne peut être ni renommée ni supprimée tant que quelque chose la lit.
- Une modification d'une liste atteint chaque règle qui la lit à la prochaine exécution de la règle. Les règles de corrélation et **Exécuter sur les événements passés** lisent aussi les listes.
- Un moniteur d'événements de sécurité lit des listes dans son **Filtrer par listes de surveillance**, et une recherche sur **Événements** ou dans une chasse en lit une avec `user:%vip_users%`. Un signe moins devant, comme dans `-ip:%admin_addresses%`, garde les événements dont le champ n'est pas sur la liste.
- Une liste contient au plus 5 000 valeurs, dont au plus 100 avec `*` et 100 plages, et un projet a au plus 200 listes : pour une liste plus longue, suivez un flux de renseignements sur les menaces. Quiconque peut créer, modifier ou supprimer des règles de détection peut faire de même avec les listes, et quiconque peut modifier les règles de détection ajoute, modifie et retire leurs valeurs. Chaque rôle Security peut les lire, et chaque changement est gardé dans le journal d'audit du projet.

### Exécuter sur les événements passés

**Exécuter sur les événements passés** montre ce qu'une règle aurait trouvé si elle avait tourné, sans rien ouvrir, envoyer ni écrire. Il se trouve dans la ligne d'une règle, pour la règle telle qu'enregistrée, et sous **Règle Sigma (YAML)** dans le formulaire de la règle, pour la règle telle qu'elle y est, avant que vous ne l'enregistriez. Choisissez **Dernières 24 heures**, **7 derniers jours** ou **30 derniers jours**.

- Une règle est comptée comme ses exécutions la comptent : par fenêtres aussi longues que son **Intervalle d'évaluation (minutes)**, un groupe se déclenchant dans une fenêtre quand son compte y atteint le **Seuil de nombre de correspondances**. Une corrélation est lue sur toute la période, et liste les groupes auxquels elle aurait correspondu, chacun avec ce qui s'est passé.
- La réponse dit combien de fois la règle se serait déclenchée, combien de fois par jour, pour combien d'utilisateurs, d'hôtes ou d'adresses, et combien d'événements ont correspondu. Les 50 groupes qui se sont le plus déclenchés sont listés, chacun avec ses événements et le moment de son dernier déclenchement.
- Les exceptions d'une règle enregistrée s'appliquent, et la réponse dit combien d'événements elles ont ignorés et combien de déclenchements elles ont évités. Une règle qui ne se serait pas déclenchée dit à quel point elle en était proche : combien d'événements ont correspondu, et le seuil qu'aucun groupe n'a atteint dans une fenêtre.
- Une règle qui se déclencherait plus de 20 fois par jour se déclenche plus souvent qu'une personne ne peut l'examiner, et la réponse le dit, avec des moyens de la rendre plus discrète.
- Elle ne lit que les sources que vous pouvez lire. Une exécution qui dure plus de 45 secondes est arrêtée et le dit : choisissez une période plus courte.

## Moniteurs d'événements de sécurité

Un moniteur d'événements de sécurité compte les événements qui correspondent à ses filtres sur une fenêtre glissante et applique au comptage les critères habituels des moniteurs : il change le statut du moniteur, ouvre des alertes ou des incidents, et alerte l'astreinte. Créez-en un sous **Moniteurs → Créer un moniteur**, avec **Événements de sécurité** comme type ; il y est listé avec vos autres moniteurs.

Son formulaire affiche **Surveiller les événements contenant ce texte**, **Surveiller les événements de sécurité pendant (durée)**, **Gravité de l'événement** et **Classe d'événements**. **Filtrer par service**, **Filtrer par attributs** et **Filtrer par listes de surveillance** attendent sous **Plus de champs**, dont l'en-tête montre ceux qu'un moniteur utilise. **Filtrer par listes de surveillance** garde les événements dont le champ est, ou n'est pas, sur l'une de vos [listes de surveillance](#listes-de-surveillance). Ses critères vérifient **Nombre d'événements de sécurité**.

Un événement compte à partir de son arrivée, pendant toute la durée de la fenêtre, même s'il s'est produit avant. Un événement qui arrive plus d'un jour après s'être produit n'est pas compté. Une connexion importe d'un coup les événements de plusieurs minutes à chaque interrogation : pour alerter sur un nombre d'événements, ou quand aucun n'arrive, choisissez une fenêtre au moins aussi longue que son intervalle.

| | Règle de détection | Moniteur d'événements de sécurité |
| --- | --- | --- |
| Correspond à | Une règle Sigma | Des filtres sur la gravité, la classe, le message, le service, les attributs et les listes de surveillance |
| Fenêtre | Bout à bout, une par exécution | Glissante : des 5 dernières secondes aux 24 dernières heures |
| Compte par groupe | Oui, avec **Champ de regroupement** | Non : un seul comptage pour tout ce qui correspond |
| Ouvre | Des alertes, des incidents et des constats | Un statut, des alertes et des incidents |
| Se rétablit | Non : les alertes restent ouvertes jusqu'à leur résolution | Oui : le statut revient quand le comptage revient |

Écrivez la détection elle-même comme une règle, avec son seuil. Utilisez un moniteur quand vous voulez une fenêtre glissante, un statut qui se rétablit seul, une page de statut ou des politiques d'astreinte différentes par critère.

### Surveiller vos détections

Les constats sont des événements, donc un moniteur peut surveiller les règles elles-mêmes :

- Tempêtes : un moniteur sur la classe `Detection Finding`, qui compte chaque constat. Vingt règles différentes qui se déclenchent en une heure sont un signal qu'aucune règle seule ne peut voir.
- Changements de rythme : filtrez sur le `oneuptime.detection.rule_id` d'une règle. Une règle qui se déclenche chaque semaine et soudain cinquante fois par heure appelle une autre réponse.
- Silence : des constats qui tombent à zéro, alors que vous en voyez d'habitude quelques-uns, signifient le plus souvent qu'une source a cessé d'envoyer. Utilisez un critère qui vérifie un comptage inférieur à un nombre.

L'action **Créer un moniteur** dans la ligne d'une règle ouvre un nouveau moniteur déjà réglé ainsi : la classe `Detection Finding`, l'ID de la règle (jamais son nom, qu'un renommage changerait) et la dernière heure. Un tel moniteur compte des constats, un par groupe et par exécution, pas les événements qui se trouvent derrière. Pour exiger un nombre d'événements avant tout déclenchement, utilisez le **Seuil de nombre de correspondances** de la règle.

## Renseignement sur les menaces

**Renseignement sur les menaces** s'abonne à des flux STIX/TAXII d'adresses IP, de domaines, d'URL, d'adresses e-mail et de hachages de fichiers malveillants connus. Les événements qui en mentionnent un sont marqués à l'arrivée par des attributs `threat.*`, sur lesquels les règles et les moniteurs peuvent filtrer, et chaque minute les événements récents sont confrontés aux flux, ouvrant alertes et constats comme une règle. Voir [Renseignement sur les menaces](/docs/telemetry/threat-intelligence).

## Conservation et facturation

Les événements de sécurité sont facturés par Go ingéré, comme le reste de votre télémétrie, et conservés selon votre conservation de télémétrie : la **Conservation par défaut (jours)** du projet, sous **Paramètres du projet → Télémétrie & APM → Rétention des données**, ou une conservation réglée sur le service de télémétrie auquel ils appartiennent. Quand la conservation d'un événement prend fin, il est supprimé.

Tout ce qui, dans Événements de sécurité, lit des événements passés ne lit que les événements encore conservés, et dit quand il lui en faudrait davantage :

- Une règle **Vu pour la première fois** dont la durée dépasse la conservation des événements juge qu'une valeur est nouvelle d'après les jours conservés : avec une durée de 30 jours et 15 jours conservés, ses alertes et ses dossiers disent `First awsRegion in 15 days`, et une valeur vue pour la dernière fois il y a 20 jours est considérée comme nouvelle. Sa ligne affiche **Attention requise**, et **Voir l'erreur** dit quoi changer. Le formulaire de la règle et le détail d'une règle dans la bibliothèque de règles le disent avant qu'elle soit enregistrée ou ajoutée. Un comptage ou une séquence dont la fenêtre dépasse la conservation des événements ne compte que ceux-là.
- **Exécuter sur les événements passés** sur une période qui commence avant les événements conservés dit que les événements de sécurité sont conservés 15 jours, donc qu'il a remonté 15 jours, et ce qu'il n'a pas trouvé ne vaut que pour ces jours-là. Un événement survenu plus tôt mais arrivé en retard reste conservé, et reste lu. Une règle **Vu pour la première fois** dit quelle part des 30 jours précédant la période elle a pu voir.
- Une chasse dont la **Plage temporelle** dépasse la conservation des événements ne trouve rien de plus ancien, et son formulaire le dit.

**Paramètres du projet → Télémétrie & APM → Rétention des données** liste les règles activées qui remontent plus loin que sa **Conservation par défaut (jours)**. Pour les couvrir, conservez les événements plus longtemps, avec **Modifier la rétention** sous une règle, ou raccourcissez la durée d'une règle à ce qui est conservé. OneUptime conserve 15 jours sauf si vous le changez, car la conservation fixe ce que coûte votre télémétrie et combien de temps les données personnelles des événements, comme les adresses et les noms d'utilisateur, sont gardées. Une nouvelle conservation s'applique aux événements qui arrivent à partir de ce moment, donc les règles voient plus loin à mesure que ces événements vieillissent.

## Effacer une personne

Quand quelqu'un vous demande d'effacer ses données, par exemple au titre de l'article 17 du RGPD, effacez-le dans **Événements de sécurité → Paramètres → Demandes d'effacement**. Sélectionnez **Effacer la personne** et saisissez son ID utilisateur ou son adresse e-mail tels que vos journaux les contenaient avant que votre règle de nettoyage Hash ne les masque, ou le jeton qu'un événement affiche à leur place. Une adresse e-mail est aussi effacée en minuscules. Indiquez votre propre référence dans **Référence**, comme le numéro de ticket de la demande, jamais le nom de la personne.

Ce que fait la demande :

- En moins d'une minute, la personne n'est plus nommée. Le coffre des utilisateurs refuse désormais ses jetons, si bien qu'aucun événement, cas ou playbook ne la nomme plus, même quand un événement ultérieur porte le même jeton : cet événement garde le jeton comme utilisateur, comme pour tout jeton sans utilisateur conservé. Conserver un jeton qui revient nommerait de nouveau la personne, ce qu'elle vous a justement demandé de cesser.
- En quelques minutes, la demande supprime les entrées du coffre la concernant et remet le jeton à sa place dans les événements qui la nommaient via le coffre : **Utilisateur source**, **Utilisateur cible**, les observables et les attributs. Elle fait de même dans les Detection Findings qu'une règle de détection ou un flux de renseignement a écrits à son sujet, dans leur message, leurs observables et leurs attributs, et marque chacun de ces résultats avec `oneuptime.finding_user_erased`. Elle la retire des titres, entités et événements conservés des cas et des détections, ainsi que du risque des entités, y compris là où une corrélation l'associe à une autre valeur, comme `alice@example.com / 203.0.113.7`.
- Les empreintes de ce qui la nommait changent aussi. Une règle de détection ou un flux de renseignement calcule l'empreinte de la valeur qui sert à regrouper, comme un utilisateur, avec une clé de votre projet, de sorte que personne ne peut déduire une empreinte d'une supposition. Les empreintes de la personne, dans l'ID d'événement d'un Detection Finding, dans les détections et dans les alertes et incidents qu'une détection a ouverts, deviennent celles du jeton : l'empreinte qu'une règle calcule à sa prochaine correspondance pour la personne, si bien qu'une alerte ouverte continue de regrouper ces correspondances. Cela vaut aussi pour une corrélation qui n'écrit aucun Detection Finding et n'ouvre aucun cas : l'effacement lit ses valeurs dans les titres des alertes et des incidents qu'elle a ouverts, et dans le risque des autres entités de son groupe, et ne garde que celles que leurs empreintes confirment.
- Quand un flux de renseignement liste l'adresse e-mail de la personne, plus rien de ce qu'OneUptime a écrit sur la correspondance ne pointe vers l'indicateur du flux. Dans le Detection Finding, les événements qui correspondaient au flux, la détection et le cas, ainsi que l'alerte ou l'incident que la correspondance a ouvert, l'ID de l'indicateur devient `[INDICATOR:…]`, une empreinte du jeton, et le nom et la confiance de l'indicateur disparaissent : `(email-addr, confidence 80)` devient `(email-addr)`. Dans un petit flux dont les quelques adresses ont chacune leur propre confiance, la confiance seule pourrait ramener à une adresse, et une tranche de celle-ci aussi, donc aucune n'est conservée. Pour la même raison, le Detection Finding et la détection prennent la gravité qu'a une correspondance sur un indicateur sans confiance, **Moyen**, quelle que soit celle que la confiance de l'indicateur leur avait donnée. Le flux et le type de l'indicateur restent. Les événements perdent aussi l'adresse qui correspondait au flux, `threat.indicator_value`, qui reçoit le jeton.
- Ce que cette confiance décidait est recalculé comme si l'indicateur n'en avait aucune, là où personne ne l'a fixé à la main. Un cas que la correspondance a ouvert prend la priorité la plus urgente que donnent maintenant ses détections, la priorité à laquelle les personnes en ont été averties n'est jamais plus urgente que celle-ci, et ses objectifs de réponse ni atteints ni manqués encore se déplacent comme un changement de priorité les déplace. Une alerte ou un incident que la correspondance a ouvert prend la gravité qu'obtient une correspondance sans confiance, la ligne qui l'a annoncé dit celle-ci, et ses rappels et les échéances SLA d'un incident suivent. Personne n'est alerté ni prévenu de nouveau : aucune politique d'astreinte ne s'exécute et rien n'est publié. Une ligne dans la chronologie du cas, ou dans le fil d'activité de l'alerte ou de l'incident, dit que la valeur a été recalculée pour un effacement, jamais ce qu'elle était. Un cas qu'une personne a ouvert, ou dont une personne, un playbook ou OneUptime AI a changé la priorité, garde sa priorité, et une alerte ou un incident dont la gravité a été changée, ou n'est pas celle que donnait la confiance, garde sa gravité.
- Une exécution de playbook ou une action d'OneUptime AI qui attend une approbation pour agir sur elle est retirée, et dit pourquoi.

Chaque demande affiche son statut, **En file d'attente**, **Effacement en cours**, **Effacée** ou **Échec**, et ce qu'elle a changé : les entrées du coffre supprimées, les événements et cas qui ne la nomment plus et les propositions retirées. Tant qu'elle affiche **Effacement en cours**, une ligne en dessous dit où elle en est : le retrait de la personne des cas et des événements, l'attente de l'application de ces changements, la lecture des Detection Findings (quelle passe, et jusqu'à l'heure de quel résultat), le moment où commence la vérification finale, et la vérification finale elle-même. L'effacement commence deux minutes après le dépôt de la demande, une fois qu'aucun serveur OneUptime ne nomme plus la personne, et une demande n'affiche **Effacée** que lorsque chaque changement a été appliqué et qu'une dernière lecture des Detection Findings du projet ne trouve plus rien à changer. Cette lecture attend qu'aucune détection ayant lu le nom de la personne ne puisse encore être en cours, si bien qu'une demande affiche généralement **Effacée** environ 15 minutes après son dépôt. Un projet qui a plus d'événements ou de Detection Findings qu'une exécution ne peut en lire est lu en plusieurs exécutions, chacune reprenant là où la précédente s'est arrêtée. Une demande qui échoue est retentée ; après cinq tentatives, elle affiche **Échec** avec la raison, et les propriétaires du projet reçoivent un e-mail. La personne n'est toujours pas nommée, et déposer de nouveau la demande la relance.

Ce qu'elle laisse :

- Ce que des personnes ont écrit : notes, notes de clôture, tâches, preuves, champs personnalisés et ce qu'OneUptime AI a écrit sur un cas.
- Les événements qui nommaient la personne parce que vos journaux, ou un produit que vous avez connecté, la contenaient en clair, ainsi que vos journaux et traces eux-mêmes, qui ne contiennent que le jeton.
- Les notifications déjà envoyées, les titres et descriptions des incidents et alertes qu'une détection a ouverts (sauf l'ID d'indicateur et la confiance d'un flux de renseignement), l'activité d'un cas, les exports, les sauvegardes et le journal d'audit.
- La priorité d'un cas, ou la gravité d'une alerte ou d'un incident, fixée à la main, comme ci-dessus. Et la gravité d'un épisode que l'alerte ou l'incident a rejoint : la gravité d'un épisode ne fait que monter avec celle de ses membres, et reste telle quelle.
- Les propres indicateurs d'un flux de renseignement. Le flux continue de lister l'adresse, et ses indicateurs restent tels que le flux les a. Le flux qui a correspondu, le type de l'indicateur et le moment restent aussi, si bien qu'un flux qui liste une seule adresse e-mail, ou chacune de ses quelques adresses à un moment différent, peut encore désigner la personne.
- Le risque qu'une corrélation a attribué aux autres entités de son groupe, quand la corrélation regroupe aussi par une valeur qui ne porte aucun risque, comme un processus, et n'ouvre aucune alerte, aucun incident ni aucun cas. Plus rien ne dit quelle était cette valeur, si bien que l'empreinte du groupe reste telle qu'elle était.
- Sur un OneUptime auto-hébergé dont le `ENCRYPTION_SECRET` a changé, les jetons créés avant le changement : effacez chacun par le jeton qu'un événement affiche.

La demande conserve qui l'a déposée et quand, votre référence et les jetons de la personne, grâce auxquels le coffre continue de les refuser. L'ID utilisateur ou l'adresse e-mail, et les noms sous lesquels l'effacement trouve la personne, sont stockés chiffrés, là où aucune page, aucun export ni aucune API ne peut les lire, et effacés une fois l'effacement terminé ; ClickHouse ne reçoit jamais que les jetons. Les demandes ne peuvent être ni modifiées ni supprimées : elles sont votre trace de l'effacement.

Les Propriétaires du projet, les Administrateurs du projet, les Administrateurs de la sécurité et toute personne disposant de Create Security Erasure Request, comme votre délégué à la protection des données, peuvent déposer une demande, depuis la page ou via `/security-user-erasure-request` de l'API. Chaque rôle de sécurité peut les lire.

## Dépannage

:::details Les événements n'apparaissent pas
Vérifiez la clé dans `x-oneuptime-token` et le chemin, `/security-events/v1/ingest`. Vérifiez ensuite la fenêtre dans **Événements**, la dernière journée sauf si vous la changez : un événement est placé à sa propre heure, donc un événement à l'horodatage plus ancien en sort.
:::

:::details Une règle ne correspond jamais
Vérifiez son **Statut** : avec **Désactivé**, la règle ne s'exécute pas, et avec **Échec de l'exécution**, **Voir l'erreur** dans sa ligne en donne la raison. Ouvrez un événement auquel elle aurait dû correspondre et comparez-le à la règle, champ par champ : une valeur simple doit égaler tout le champ, donc utilisez `contains` ou `*` pour une partie. Un attribut se nomme comme dans l'événement (`threat.matched`, pas `attributes.threat.matched`). Avec un seuil supérieur à 1, les correspondances doivent tomber dans une seule exécution, ou dans une seule fenêtre pour une règle en temps réel.
:::

:::details Impossible d'activer Exécuter en temps réel
La règle lit une expression régulière, elle-même ou dans une règle que lit sa corrélation, et le formulaire l'indique : utilisez `contains`, `startswith` ou `endswith` à la place de `re`. Un projet exécute au plus 50 règles en temps réel : désactivez-le d'abord sur une autre règle.
:::

:::details Une règle en temps réel qui compte ne s'est déclenchée qu'une fois pour une longue rafale
Elle se déclenche dès qu'un groupe atteint son comptage dans une fenêtre, et au plus une fois par fenêtre : les événements qui suivent dans la même fenêtre ne donnent pas de nouvelle détection. Si la rafale continue, la fenêtre suivante se déclenche à nouveau. Selon son calendrier, elle se serait aussi déclenchée une fois pour cette fenêtre, quelques minutes plus tard.
:::

:::details Une règle a correspondu, mais aucune alerte ne s'est ouverte
**Alertes et incidents** est réglé sur **Déclarer un incident** ou **Aucun des deux**, ou une alerte pour la même règle et la même valeur de groupe est encore ouverte, et les correspondances suivantes s'y ajoutent. Un projet a besoin d'au moins une gravité d'alerte pour que les règles ouvrent des alertes.
:::

:::details Une règle ouvre trop d'alertes
Chaque valeur du **Champ de regroupement** reçoit sa propre alerte : regroupez sur quelque chose de plus large, relevez le seuil ou ajoutez un comptage distinct. Si c'est le rythme qui compte plutôt que chaque correspondance, réglez **Alertes et incidents** sur **Aucun des deux** et placez un moniteur sur les constats de la règle.
:::

:::details Une règle se déclenche sur quelque chose que vous attendez
Ajoutez une exception pour cela plutôt que de désactiver la règle : **Ajouter une exception** dans la ligne de la détection de son dossier part de la règle et de ce pour quoi elle s'est déclenchée. Pour modifier la règle elle-même, **Exécuter sur les événements passés** sous son YAML montre ce que la modification aurait trouvé avant que vous n'enregistriez.
:::

:::details Une exception n'ignore pas ce qu'elle devrait
Vérifiez son **Statut** dans **Exceptions de règle** : une exception au statut **Expiré** n'ignore rien, et une fenêtre de temps n'ignore que les événements entre ses deux heures. Une entité est cherchée comme celui qui agit, comme celui qui subit l'action et parmi les `observables` de l'événement ; pour ignorer une valeur d'un autre champ, ajoutez une exception **Une valeur** qui nomme ce champ. Sans `*`, une valeur doit égaler tout le champ : `svc-*` ignore `svc-backup`, et `svc-` ne l'ignore pas.
:::

:::details Une règle qui lit une liste de surveillance ne correspond pas
Ouvrez la liste et vérifiez ses valeurs : une valeur sans `*` doit être égale au champ entier, quelle que soit la casse, et une liste qui suit un flux de renseignements sur les menaces ne contient que les indicateurs actifs du flux qui sont de son type. Vérifiez que la règle lit le champ que vos événements remplissent : **Utiliser cette liste** commence par le champ où se trouve d'habitude une liste de son type. Une modification d'une liste atteint une règle à sa prochaine exécution.
:::

:::details Une liste de surveillance ne peut être ni renommée ni supprimée
Des règles, des moniteurs ou des chasses la lisent encore par son nom, et le message les nomme. Changez le nom en eux, ou retirez-en la liste, puis renommez-la ou supprimez-la.
:::

:::details Une liste lue depuis une adresse affiche une erreur
Sa page dit pourquoi sous **Lue depuis une adresse**, avec ce que l'adresse a répondu, et la liste garde les valeurs de sa dernière lecture réussie. L'adresse doit commencer par `https`, répondre depuis Internet sans connexion et télécharger un fichier texte ou CSV d'au plus 4 Mo, pas une page web. Corrigez-la dans **Modifier**, puis choisissez **Lire maintenant**.
:::

:::details L'exécution sur les événements passés ne trouve rien
Elle ne lit que la période choisie et les sources que vous pouvez lire. Quand des événements ont correspondu mais qu'aucun groupe n'a atteint le **Seuil de nombre de correspondances** dans une fenêtre, la réponse dit combien ont correspondu : baissez le seuil, ou comptez sur un **Intervalle d'évaluation (minutes)** plus long.
:::

## Étapes suivantes

:::cards
- [Renseignement sur les menaces](/docs/telemetry/threat-intelligence): Confronter vos événements à des flux STIX/TAXII.
- [Dossiers de sécurité et playbooks](/docs/telemetry/security-cases): Traiter ce que trouvent vos règles, et y répondre avec des playbooks.
- [Google SecOps](/docs/integrations/google-secops): Faire entrer les détections et les événements de Chronicle.
- [Syntaxe de recherche](/docs/telemetry/search-syntax): Tout ce que comprend la barre de recherche.
- [Référence des autorisations](/docs/permissions/reference): Les rôles de sécurité, et ce que chacun peut faire.
:::
