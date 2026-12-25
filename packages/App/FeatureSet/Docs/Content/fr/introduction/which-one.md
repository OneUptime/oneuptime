# Lequel choisir ?

Certaines choses se ressemblent dans OneUptime. Cette page met chaque groupe côte à côte, avec ce à quoi sert chacun, pour que vous choisissiez le bon du premier coup. Chaque tableau tient sur un écran, et sa première colonne ouvre la page qui traite ce choix en détail.

:::cards
- [Incident, alerte ou autre type de problème ?](#incident-alerte-ou-autre-type-de-problème): Ce que devient un problème dans OneUptime.
- [Flux de travail, runbook, playbook ou règle IA ?](#flux-de-travail-runbook-playbook-ou-règle-ia): Avec quoi automatiser.
- [Groupe de moniteurs, service ou étiquette ?](#groupe-de-moniteurs-service-ou-étiquette): Comment regrouper ce que vous surveillez.
- [Sonde, agent, collecteur ou agent Runbook ?](#sonde-agent-collecteur-ou-agent-runbook): Quoi installer, et la clé que chacun utilise.
- [Tableau de bord, tableau de bord public ou page de statut ?](#tableau-de-bord-tableau-de-bord-public-ou-page-de-statut): Quoi partager, et avec qui.
- [Moniteur Serveur / VM ou Hôtes ?](#moniteur-serveur-vm-ou-hôtes): Deux façons de surveiller une machine.
- [Site web, API, Synthétique ou Real User Monitoring ?](#site-web-api-synthétique-ou-real-user-monitoring): Comment surveiller ce que voient vos utilisateurs.
- [Filtre de rejet, règle de masquage, pipeline de journaux ou Scrub It ?](#filtre-de-rejet-règle-de-masquage-pipeline-de-journaux-ou-scrub-it): Où filtrer, masquer ou transformer la télémétrie.
- [Quelle fonctionnalité d'IA utiliser ?](#quelle-fonctionnalité-dia-utiliser): Toutes les capacités d'IA de OneUptime côte à côte.
- [Cloud, App Platforms ou Serverless ?](#cloud-app-platforms-ou-serverless): Quelle vue cloud ouvrir.
- [Quel produit de base de données utiliser ?](#quel-produit-de-base-de-données-utiliser): Observabilité, contrôles de santé, assertions SQL, qualité des données et sécurité.
:::

## Incident, alerte ou autre type de problème ?

La plupart des problèmes sont un incident ou une alerte : choisissez selon qui le problème touche. Les autres sont des enregistrements que OneUptime tient pour vous, et chacun d'eux peut mener à un incident ou à une alerte.

| Enregistrement | Ce que c'est | Quand l'utiliser |
| --- | --- | --- |
| [Incident](/docs/incidents/index) | Un problème qui touche vos utilisateurs. Il peut alerter la personne d'astreinte et apparaître sur vos pages de statut. | Les clients le remarquent, ou vont bientôt le remarquer : une panne, un ralentissement, un paiement qui échoue. |
| [Alerte](/docs/alerts/index) | Un problème pour votre équipe. Elle peut alerter la personne d'astreinte, mais n'apparaît jamais sur une page de statut. | Votre équipe doit agir avant que les utilisateurs ne remarquent quoi que ce soit : un disque qui se remplit, un certificat sur le point d'expirer. |
| [Épisode](/docs/incidents/episodes) | Un groupe d'incidents liés, ou d'alertes liées, traités comme un seul. | Une même cause a déclenché de nombreux incidents ou alertes. Les règles de regroupement ouvrent des épisodes pour vous. |
| [Exception](/docs/telemetry/exceptions) | Toutes les occurrences d'une erreur que lève votre code, regroupées, avec sa trace de pile. | Vous voulez corriger un bug. Un moniteur d'exceptions peut créer une alerte ou un incident quand les erreurs grimpent en flèche. |
| [Analyse IA](/docs/ai/ai-sre#analyses-détection-proactive) | Un problème que OneUptime a trouvé dans votre télémétrie avant que quoi que ce soit n'alerte, comme un pic de journaux d'erreur. | Vous voulez être prévenu tôt. Une analyse n'alerte jamais personne et n'ouvre jamais d'incident : elle attend dans une boîte de réception. |
| [Dossier de sécurité](/docs/telemetry/security-cases) | Une menace qui mérite une enquête, avec toutes les détections portant sur le même utilisateur, hôte ou adresse. | Votre équipe de sécurité enquête. **Déclarer un incident** sur un dossier ouvre un incident quand des utilisateurs sont touchés. |

Une alerte peut être liée à l'incident dont elle s'avère faire partie : commencer par une alerte ne fait donc rien perdre.

## Flux de travail, runbook, playbook ou règle IA ?

Tous les quatre peuvent s'exécuter tout seuls. Choisissez selon ce sur quoi ils agissent et qui a écrit les étapes.

| Outil | Ce qu'il fait | Quand l'utiliser |
| --- | --- | --- |
| [Workflow](/docs/workflows/index) | Des blocs sur un canevas qui s'exécutent quand leur déclencheur se produit : un incident est créé, une planification arrive à échéance, un autre outil appelle une URL. | Vous voulez relier OneUptime à d'autres outils, ou agir sur ses enregistrements, sans écrire de code. |
| [Runbook](/docs/runbooks/index) | Votre procédure de réponse sous forme d'étapes, des checklists manuelles aux scripts, requêtes HTTP et kubectl, exécutée sur un incident, une alerte ou un événement de maintenance. | Les intervenants doivent suivre les mêmes étapes à chaque fois. Les règles de runbook lancent un runbook sur les incidents qui correspondent. |
| [Playbook](/docs/telemetry/security-cases#playbooks) | Des étapes qui répondent à un dossier de sécurité : préserver les preuves, alerter la personne d'astreinte, suspendre un utilisateur. | Votre équipe de sécurité répond au même type de menace de la même façon à chaque fois. |
| [Règle IA](/docs/ai/ai-sre#quels-incidents-sont-investigués-et-corrigés) | Décide quels nouveaux incidents et alertes OneUptime AI examine et corrige, et si elle demande d'abord. | OneUptime AI ne doit travailler que sur certains incidents, ou corriger sans demander. Sans règle, elle les examine tous. |

## Groupe de moniteurs, service ou étiquette ?

Tous les trois rassemblent des choses, pour des lecteurs différents. Ils fonctionnent aussi ensemble : les moniteurs d'un service peuvent former un groupe de moniteurs, et tous peuvent porter la même étiquette.

| Choix | Ce que c'est | Quand l'utiliser |
| --- | --- | --- |
| [Groupe de moniteurs](/docs/monitor/monitor-groups) | Plusieurs moniteurs réunis en un seul statut, le pire d'entre eux, avec sa propre disponibilité. | Les clients doivent voir une seule ligne sur une page de statut pour quelque chose fait de plusieurs moniteurs, comme Checkout. |
| [Service](/docs/telemetry/services) | Une application que OneUptime a trouvée dans votre télémétrie, avec ses journaux, traces, métriques, incidents et propriétaires sur une seule page. | Vous voulez tout ce qui concerne une application au même endroit. Il apparaît tout seul à partir de son `service.name`. |
| [Étiquette](/docs/configuration/label-and-owner-rules) | Un mot-clé que vous posez sur les moniteurs et la plupart des autres enregistrements. Un enregistrement peut en porter plusieurs. | Vous voulez filtrer des listes, limiter les autorisations d'une équipe ou cibler des enregistrements dans des règles. |

Les groupes de moniteurs sont désactivés au départ : activez-les sous **Paramètres du projet → Basique → Produits**.

## Sonde, agent, collecteur ou agent Runbook ?

L'essentiel de OneUptime ne nécessite aucune installation : n'installez quelque chose que pour atteindre ce que OneUptime ne voit pas de l'extérieur. Chaque élément se connecte en sortie, avec un type de clé qui lui est propre.

| À installer | Ce qu'il fait | Quand l'installer | Clé utilisée |
| --- | --- | --- | --- |
| [Sonde personnalisée](/docs/probe/custom-probe) | Exécute les vérifications de vos moniteurs depuis l'intérieur de votre réseau. | Ce que vous vérifiez se trouve derrière votre pare-feu. Les sondes de OneUptime vérifient ce qui est public. | Son propre ID de sonde et sa propre clé |
| [Agent d'infrastructure](/docs/monitor/server-monitor) | Rapporte le CPU, la mémoire, les disques et les processus d'une machine à un ancien moniteur Serveur / VM. | Vous maintenez un moniteur Serveur / VM existant ; utilisez Hôtes pour les nouveaux serveurs. | La clé secrète du moniteur |
| [OpenTelemetry Collector](/docs/telemetry/hosts) | Envoie les métriques, journaux et processus d'une machine. **Ajouter un hôte** l'installe en une seule commande. | Vous voulez une machine sous **Hôtes**, avec sa télémétrie. | Une clé d'ingestion |
| [Agent Kubernetes](/docs/telemetry/kubernetes-agent) | Collecte les métriques, événements, journaux et traces d'un cluster. Vous l'installez avec Helm. | Vous exploitez Kubernetes. | Une clé d'ingestion |
| [Agent Runbook](/docs/runbooks/agents) | Exécute des étapes de runbook, comme Bash, SSH et kubectl, dans votre infrastructure. | Vos runbooks doivent atteindre vos propres hôtes et clusters. | Son propre ID d'agent Runbook et sa propre clé |

### Clé d'ingestion ou clé API ?

| Clé | Ce qu'elle permet | Où la créer |
| --- | --- | --- |
| [Clé d'ingestion](/docs/telemetry/ingestion-keys) | Envoyer de la télémétrie dans le projet, et rien d'autre. | **Paramètres du projet → Télémétrie & APM → Clés d'ingestion** |
| [Clé API](/docs/permissions/index#clés-dapi) | Lire et modifier le projet via l'API, la CLI, Terraform ou un assistant IA, avec les autorisations que vous lui donnez. | **Paramètres du projet → Avancé → Clés API** |

Aucune ne fonctionne à la place de l'autre.

## Tableau de bord, tableau de bord public ou page de statut ?

Choisissez selon qui doit le voir.

| Partage | Qui le voit | Quand l'utiliser |
| --- | --- | --- |
| [Tableau de bord](/docs/dashboards/index) | Les personnes qui se connectent à votre projet. | Votre équipe suit des graphiques et des listes : un écran d'astreinte, la vue propre à une équipe. |
| [Tableau de bord public](/docs/dashboards/sharing) | Toute personne disposant du lien, sauf si vous ajoutez un mot de passe, le limitez à certaines adresses IP ou l'hébergez sur votre propre domaine. | Des personnes extérieures au projet doivent voir vos graphiques, comme un partenaire ou un écran au mur. |
| [Page de statut](/docs/status-pages/index) | Vos clients, en public, ou seulement les utilisateurs privés que vous y admettez. | Les clients veulent savoir si vos services fonctionnent, et être prévenus des incidents et des maintenances. |

Une page de statut parle en incidents et avec les noms que vous donnez à vos moniteurs ; un tableau de bord montre les chiffres qui se cachent derrière.

## Moniteur Serveur / VM ou Hôtes ?

Utilisez Hôtes pour tous les nouveaux serveurs Linux, Windows et macOS. Les moniteurs Serveur / VM sont anciens : ceux déjà créés continuent de fonctionner, mais la création de moniteur ne les propose plus.

| Choix | Ce que cela apporte | À utiliser quand |
| --- | --- | --- |
| [Moniteur Serveur / VM](/docs/monitor/server-monitor) | Ancien moniteur alimenté par l'agent d'infrastructure, avec des critères qui créent des alertes ou incidents sur le CPU, la mémoire, le disque ou les processus. | Vous avez déjà des moniteurs Serveur / VM en fonctionnement et souhaitez les conserver tels quels. |
| [Hôtes](/docs/telemetry/hosts) | Recommandé pour tous les nouveaux serveurs : OpenTelemetry Collector géré via OpAMP, avec métriques, journaux, processus, moniteurs d'hôte et liens vers les services et traces. | Vous ajoutez un nouveau serveur ou une nouvelle VM, ou vous voulez une observabilité d'infrastructure sur tout le parc avec configuration à distance. |

Un Moniteur Serveur / VM utilise la clé secrète du moniteur ; Hôtes utilise une clé d'ingestion.

## Site web, API, Synthétique ou Real User Monitoring ?

Les trois premiers lancent des vérifications planifiées depuis des sondes. Le quatrième mesure ce que vivent réellement les navigateurs et applications mobiles.

| Choix | Comment il vérifie | À utiliser quand |
| --- | --- | --- |
| [Moniteur de site web](/docs/monitor/website-monitor) | Charge une URL depuis une sonde et vérifie le statut HTTP, le temps de réponse, les en-têtes et le texte de la page. | Vous voulez des contrôles rapides de disponibilité pour une page web ou une boutique. |
| [Moniteur d'API](/docs/monitor/api-monitor) | Envoie une requête HTTP avec méthode, en-têtes et corps personnalisés, puis évalue les champs JSON, le statut et la latence. | Vous voulez vérifier des points de terminaison REST, GraphQL ou webhooks. |
| [Moniteur synthétique](/docs/monitor/synthetic-monitor) | Exécute un script Playwright dans un vrai navigateur sans interface sur des parcours en plusieurs étapes comme la connexion ou le paiement. | Vous devez tester des parcours interactifs, le rendu JavaScript ou des captures d'écran. |
| [Real User Monitoring](/docs/rum/index) | Collecte les chargements de pages, les Core Web Vitals, les appels réseau et les erreurs frontend depuis de vraies sessions. | Vous voulez voir comment de vrais utilisateurs vivent votre application selon leurs appareils et régions. |

Utilisez des sondes pour détecter les pannes même sans trafic, et le Real User Monitoring pour mesurer l'expérience réelle.

## Filtre de rejet, règle de masquage, pipeline de journaux ou Scrub It ?

Les quatre contrôlent ce qui est conservé dans votre télémétrie. Choisissez selon que vous souhaitez rejeter des données, masquer des champs, transformer des journaux ou activer une protection PII automatique.

| Outil | Ce qu'il fait | À utiliser quand |
| --- | --- | --- |
| [Filtre de rejet](/docs/telemetry/drop-filters-and-scrub-rules) | Rejette les journaux, métriques ou traces correspondants à l'ingestion avant leur stockage ou facturation. | Des vérifications bruyantes ou de la télémétrie de débogage gaspillent espace et budget. |
| [Règle de masquage](/docs/telemetry/drop-filters-and-scrub-rules) | Masque ou hache les champs sensibles dans les journaux, traces ou métriques dès l'ingestion. | Vous connaissez exactement les clés ou motifs, comme les jetons ou e-mails, à masquer à l'arrivée. |
| [Pipeline de journaux](/docs/telemetry/log-pipelines) | Analyse, enrichit, renomme et remappe les attributs des journaux avec des processeurs ordonnés. | Des lignes de journaux brutes ont besoin de champs structurés, de niveaux de gravité ou de normalisation. |
| [Scrub It](/docs/data-security/telemetry) | Détection automatique des PII et secrets par Sécurité des données dans les flux de télémétrie, avec politiques et constats. | Vous voulez une détection continue des données sensibles et un masquage de conformité sur toute votre télémétrie. |

Les filtres de rejet et règles de masquage s'exécutent à l'ingestion avant stockage ; les pipelines de journaux transforment le reste.

## Quelle fonctionnalité d'IA utiliser ?

OneUptime propose six capacités d'IA pour des usages distincts : poser des questions, enquêter sur les incidents, exécuter des tâches opérationnelles, corriger du code, connecter des agents externes et observer vos propres LLM.

| Fonctionnalité | Ce qu'elle fait | À utiliser quand |
| --- | --- | --- |
| [Ask AI](/docs/ai/ask-ai) | Chat interactif sur les journaux, métriques, traces, incidents et moniteurs de votre projet, avec citations. | Vous voulez des réponses rapides et des requêtes sur vos données opérationnelles en direct. |
| [OneUptime AI](/docs/ai/ai-sre) | Enquête automatiquement sur les nouveaux incidents et alertes dans la télémétrie et publie ses constats sur la chronologie. | Vous voulez une analyse automatique de cause racine à chaque alerte. |
| [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents) | Agents autonomes qui diagnostiquent et corrigent les problèmes d'infrastructure avec vos runbooks et Runners. | Vous voulez des remédiations opérationnelles guidées ou automatiques sur vos hôtes et clusters. |
| [Code](/docs/ai/ai-agent) | Se connecte à vos dépôts de code, diagnostique les bogues depuis les exceptions ou incidents et ouvre des pull requests. | Vous voulez que l'IA remonte au code source et propose des correctifs. |
| [MCP Server](/docs/ai/mcp-server) | Expose les outils OneUptime via Model Context Protocol à des clients d'IA externes comme Claude, Cursor et VS Code. | Vous voulez que votre propre assistant de code ou d'exploitation lise et agisse dans OneUptime. |
| [AI / LLM Observability](/docs/telemetry/ai-llm-observability) | Surveille vos propres applications d'IA : latence des modèles, consommation de jetons, coût, prompts et erreurs via OpenTelemetry. | Vous développez des fonctions LLM et voulez suivre leurs performances et leurs coûts. |

Les cinq premières vous aident à exploiter OneUptime ; AI / LLM Observability surveille les applications d'IA que vous créez.

## Cloud, App Platforms ou Serverless ?

Les trois montrent ce que vous exécutez chez les fournisseurs cloud. Choisissez selon la couche d'abstraction où tourne votre charge de travail.

| Vue | Ce qu'elle suit | À utiliser quand |
| --- | --- | --- |
| [Cloud](/docs/telemetry/cloud-accounts) | Comptes cloud (AWS, GCP, Azure), ressources d'infrastructure, posture IAM et dépenses cloud. | Vous voulez une visibilité globale par compte sur les VM, buckets, réseaux et la facturation. |
| [App Platforms](/docs/telemetry/cloud-environments) | Les plateformes gérées sur lesquelles vos applications s'exécutent : Amazon ECS et Fargate, Elastic Beanstalk, App Runner, Google Cloud Run, App Engine, Azure Container Apps, Container Instances et App Service. | Vos applications tournent sur un PaaS où builds, déploiements et journaux vivent sur la plateforme. |
| [Serverless](/docs/telemetry/serverless-functions) | Charges Function-as-a-Service comme AWS Lambda, Cloud Functions et Azure Functions. | Vous suivez les invocations, démarrages à froid, durées et erreurs par fonction. |

Connectez un compte cloud, et Cloud liste ce qu'il contient, fonctions comprises. Une application sur une plateforme gérée apparaît dans App Platforms, et une fonction dans Serverless, à l'arrivée de ses premières données OpenTelemetry.

## Quel produit de base de données utiliser ?

Les bases de données apparaissent à cinq endroits dans OneUptime car la télémétrie, la disponibilité, les requêtes SQL, la qualité des données et la sécurité répondent à des questions différentes.

| Produit | Ce qu'il vérifie | À utiliser quand |
| --- | --- | --- |
| [Databases](/docs/telemetry/databases) | Télémétrie de base de données : latence des requêtes, requêtes lentes, connexions, verrous et débit via OpenTelemetry. | Vous voulez une observabilité approfondie des performances de PostgreSQL, MySQL, MongoDB ou Redis. |
| [Moniteur de santé de base de données](/docs/monitor/database-health-monitor) | Vérifie la connectivité, le retard de réplication, la saturation du pool et la santé du moteur selon un planning. | Vous voulez être alerté dès qu'une base de données devient injoignable ou dégradée. |
| [Moniteur SQL](/docs/monitor/sql-monitor) | Exécute une requête SQL personnalisée selon un planning et vérifie les lignes ou valeurs renvoyées face à des critères. | Vous voulez vérifier des invariants métier ou opérationnels directement depuis des résultats SQL. |
| [Data Observability](/docs/data-observability/index) | Suit la fraîcheur des tables, le volume, la dérive de schéma et les anomalies dans les entrepôts et pipelines. | Les équipes data doivent savoir quand des tables analytiques deviennent obsolètes ou cassent en silence. |
| [Data Security](/docs/data-security/index) | Découvre les données sensibles, surveille les accès à risque et applique des politiques de conformité sur les dépôts de données. | Les équipes sécurité doivent repérer les PII exposées et auditer les accès aux bases. |

Commencez par Databases pour les performances, le Moniteur de santé pour la disponibilité et Data Observability pour la fraîcheur des entrepôts.

## Étapes suivantes

:::cards
- [Glossaire](/docs/introduction/glossary): Chaque mot qu'utilise OneUptime, en une phrase ou deux.
- [Concepts clés](/docs/introduction/core-concepts): Comment les éléments s'articulent, sur une seule page.
- [Démarrage rapide](/docs/introduction/quickstart): Un moniteur, une alerte d'astreinte et une page de statut en quinze minutes.
:::
