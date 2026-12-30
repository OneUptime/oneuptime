# Services

Services liste les applications et les microservices que vous exploitez. OneUptime ajoute un service dès que sa télémétrie arrive pour la première fois, puis réunit ses journaux, ses traces, ses métriques, ses exceptions, ses incidents et ses propriétaires sur une seule page, pour que chacun sache ce que fait un service, à qui il appartient et comment il se porte. Pour choisir entre un service, un groupe de moniteurs et une étiquette, consultez [Lequel choisir ?](/docs/introduction/which-one#groupe-de-moniteurs-service-ou-étiquette).

:::cards
- [Comment un service entre dans le catalogue](#comment-un-service-entre-dans-le-catalogue): Son `service.name`, dès sa première télémétrie.
- [Trouver un service](#trouver-un-service): La liste, ses filtres et ses colonnes.
- [Les pages d'un service](#les-pages-dun-service): Tout ce qui concerne un service.
- [Archiver ou supprimer un service](#archiver-ou-supprimer-un-service): Garder son historique, ou le retirer.
:::

## Comment un service entre dans le catalogue

Vous n'avez pas à créer de services. Chaque lot de télémétrie nomme le service qui l'a envoyé dans son attribut de ressource `service.name`. OneUptime range le lot sous le service qui porte ce nom, et crée le service quand le projet n'en a pas encore.

```mermaid title="Où va un lot de télémétrie"
flowchart TB
    batch["Télémétrie avec<br/>un service.name"] --> find{"Un service de<br/>ce nom ?"}
    find -->|"Oui"| known["Rangé sous<br/>ce service"]
    find -->|"Non"| create["Service créé,<br/>à son nom"]
    create --> rules["Règles d'étiquettes et<br/>de propriétaires lancées"]
    known --> update["Dernière fois vu et<br/>détails mis à jour"]
    rules --> update
```

- **Le nom fait l'identité du service.** La comparaison ignore la casse : `Checkout-API` et `checkout-api` sont un seul service. Un nouveau `service.name` crée un nouveau service.
- **Deux services ne partagent jamais un nom d'affichage.** Quand un nouveau `service.name` est déjà le **Nom d'affichage** d'un autre service, le nouveau service est affiché avec un numéro derrière, comme `checkout-api (2)`. Sa télémétrie n'appartient qu'à lui, et vous pouvez renommer les deux services.
- **Les conteneurs se nomment eux-mêmes.** La télémétrie des agents Docker et Podman nomme un service d'après son conteneur quand elle n'a pas de `service.name`.
- **Une clé d'ingestion peut nommer le service.** Les données OpenTelemetry envoyées avec une clé qui a un **Nom du service épinglé** sont rangées sous ce nom, quel que soit leur `service.name`. Voir [Clés d'ingestion](/docs/telemetry/ingestion-keys#verrouiller-une-clé-de-navigateur).
- **Les navigateurs et les téléphones ne sont pas des services.** La télémétrie d'un navigateur ou d'une application mobile, et tout ce qui est envoyé avec une clé Navigateur ou Mobile, appartient plutôt à une [application RUM](/docs/rum/applications).
- **Les étiquettes peuvent venir avec la télémétrie.** Un attribut de ressource nommé `oneuptime.label.<name>` ajoute l'étiquette `<name>:<value>` au service, par exemple `oneuptime.label.team=payments` pour `team:payments`.

À chaque arrivée de télémétrie, **Dernière fois vu** du service avance, et ses détails sont rafraîchis à partir des attributs de ressource qui l'accompagnent :

| Détail | D'après l'attribut |
| --- | --- |
| Version du service | `service.version` |
| Environnement de déploiement | `deployment.environment.name`, ou `deployment.environment` |
| Espace de noms du service | `service.namespace` |
| Environnement d'exécution | `process.runtime.name` et `process.runtime.version` |
| Technologie | `telemetry.sdk.language`, ou l'environnement d'exécution |
| Cloud | `cloud.provider`, `cloud.platform`, `cloud.region` et `cloud.account.id` |

## Avant de commencer

- **Une télémétrie qui arrive** avec un `service.name`. Voir [OpenTelemetry](/docs/telemetry/open-telemetry) : `OTEL_SERVICE_NAME` le définit.
- **Un rôle qui peut lire les services.** Propriétaire du projet, Administrateur du projet, Membre du projet, Lecteur, Administrateur des paramètres, Membre des paramètres ou Lecteur des paramètres, ou un rôle personnalisé avec la permission Read Service. Créer, modifier et supprimer des services demande Propriétaire du projet, Administrateur du projet, Membre du projet, Administrateur des paramètres ou Membre des paramètres, ou les permissions de service correspondantes.

## Trouver un service

Ouvrez **Produits → Ressources → Services**. **Tous les services** liste chaque service avec son **Nom**, sa **Santé**, sa **Description**, sa **Technologie**, son **Dernière fois vu**, ses **Étiquettes** et ses **Propriétaires**.

- Cherchez par nom ou par description, et filtrez par propriétaire ou par étiquette avec la barre au-dessus de la liste.
- Sélectionnez plusieurs services pour leur ajouter à tous des étiquettes ou des propriétaires en une fois, ou pour les archiver.
- Cliquez sur un service pour ouvrir ses pages.

Pour ajouter un service avant l'arrivée de sa télémétrie, par exemple pour définir d'abord ses propriétaires, cliquez sur **Créer : Service** et saisissez son **Nom** exactement comme son `service.name` le sera. Les règles d'étiquettes et de propriétaires s'appliquent à lui comme à un service découvert. Une fois qu'il est enregistré, le guide de configuration OpenTelemetry s'ouvre avec ce nom dans chaque extrait, et sa dernière étape, **Attendre la connexion**, indique quand les premières données du service arrivent.

## Les pages d'un service

Le menu latéral d'un service compte six sections :

| Section | Pages |
| --- | --- |
| **Basique** | **Vue d'ensemble** : requêtes, taux d'erreur et latence p95 à partir de ses spans, graphiques, déploiements d'exécution, métadonnées du catalogue et détails. **Recommandations** : moniteurs prêts à l'emploi pour le service, choisis selon son langage. **Moniteurs** : les moniteurs qui surveillent ce service, où vous pouvez lier des moniteurs existants ou en créer un nouveau déjà lié ici. **Dépendances** : appelants en amont et services, bases de données et files en aval découverts via la télémétrie. **SLO** : les SLO qui mesurent ses requêtes, où vous pouvez en créer un qui mesure déjà le service. **Propriétaires** : les personnes et les équipes qui en sont responsables. **Champs personnalisés** : les champs de métadonnées personnalisés de votre projet sur le service. **Fil d'activité** : tout ce qui lui est arrivé, de sa création à chaque modification depuis. |
| **Télémétrie** | Ses **Journaux**, **Événements de sécurité**, **Traces**, **Métriques**, **Profils**, **Exceptions** et **Source Maps**, déjà filtrés sur ce service. |
| **Activité** | Les **Incidents**, les **Alertes** et les événements de **Maintenance planifiée** qui le concernent. |
| **Sécurité** | **Sécurité des données** : les données sensibles que contiennent ses journaux, traces et exceptions, et ce qu'il faut corriger ([Données sensibles dans la télémétrie](/docs/data-security/telemetry)). **Conformité** : la situation de ces données face à chaque référentiel, avec un interrupteur qui désactive un référentiel ou une exigence pour ce service ([Conformité de Sécurité des données](/docs/data-security/compliance#sur-la-page-dune-ressource)). Cette section apparaît dès que Sécurité des données a analysé la télémétrie du service, et elle est d'abord repliée. |
| **Développeurs** | **Terraform**, **Crossplane**, **API**, **CLI** et **Assistants IA** : le service géré depuis du code. Cette section est d'abord repliée. |
| **Avancé** | **Paramètres**, **Journaux d'audit** et **Supprimer le service**. **Avancé** est replié au départ : dépliez-le d'abord. |

À côté de son nom, la **Vue d'ensemble** d'un service indique si sa télémétrie arrive : **Reçoit des données** tant que quelque chose est arrivé au cours des 30 dernières minutes, **Aucune donnée récente** dès que plus rien n'arrive, et **En attente de données** avant sa première télémétrie. Un service qui n'envoie des spans que lorsqu'il traite des requêtes affiche **Aucune donnée récente** dès que personne ne l'appelle : à lui seul, ce n'est donc pas une panne.

Les propriétaires comptent au-delà de la page : un rôle dont la portée est Owned lit la télémétrie des services qui vous appartiennent, à vous ou à vos équipes. Voir [Télémétrie](/docs/permissions/index#télémétrie).

La **Vue d'ensemble** d'un service a une carte **Utilisé par** : les moniteurs qui surveillent le service, et les SLOs qui les mesurent. Archiver ou supprimer le service, sur ses pages ou depuis la liste, les dit d'abord. Ce que vous ne pouvez pas ouvrir est compté, pas nommé.

## Modifier un service

:::steps
### Ouvrir ses paramètres

Ouvrez le service, dépliez **Avancé** dans son menu latéral et cliquez sur **Paramètres**.

### Le renommer ou le décrire

Sur **Détails du service**, cliquez sur **Modifier les détails** pour modifier son **Nom d'affichage**, sa **Description**, son **Nom du service (service.name)** ou ses **Étiquettes**. La télémétrie est associée par **Nom du service (service.name)**, donc renommer le nom d'affichage est sans risque et conserve la télémétrie existante rattachée au même service.

### Choisir sa couleur et sa pile technologique

Dans **Paramètres du service**, cliquez sur **Modifier les paramètres**. La **Couleur du service** repère le service dans les graphiques et les listes ; un nouveau service reçoit la sienne. **Pile technologique** est facultative : laissez-la vide pour afficher le langage détecté dans sa télémétrie.

### Définir les métadonnées opérationnelles

Sur **Métadonnées opérationnelles**, cliquez sur **Modifier les métadonnées opérationnelles** pour définir **Niveau de service**, **Cycle de vie**, **Politique d'astreinte par défaut**, **URL du dépôt** et **URL du runbook principal** du service.
:::

La même page contient la conservation du service, repliée sous **Plus de paramètres**. Les cartes **Conservation des données de télémétrie** et **Rétention par type de télémétrie** conservent sa télémétrie plus ou moins longtemps que la conservation par défaut du projet. Elles font partie de l'[Enterprise Edition](/docs/self-hosted/enterprise), et du forfait Scale sur OneUptime Cloud ; sans elles, la page montre ce qu'elles apportent, et le service garde la conservation du projet.

## Définir les étiquettes et les propriétaires automatiquement

Des règles donnent leurs étiquettes et leurs propriétaires aux nouveaux services dès leur création, services découverts compris. Elles se trouvent sous **Services → Paramètres → Règles de propriétaire** et **Services → Paramètres → Règles d'étiquettes** ; **Paramètres** est replié au départ dans le menu latéral. Voir [Règles d'étiquettes et de propriétaires](/docs/configuration/label-and-owner-rules).

## Archiver ou supprimer un service

Archivez un service que vous ne surveillez plus mais dont vous voulez garder l'historique. Un service archivé est masqué dans **Tous les services**, mais il continue de recevoir de la télémétrie. Archivez-le depuis sa page **Paramètres**, ou sélectionnez-en plusieurs dans la liste. Pour en rétablir un, ouvrez **Services → Avancé → Archivé**.

> [!WARNING]
> Supprimer un service supprime aussi ses source maps, ainsi que les règles de pipeline de métriques et les budgets de coût LLM définis pour lui. Si OneUptime reçoit encore sa télémétrie, le service est recréé, sans les étiquettes, les propriétaires et les paramètres que vous lui aviez donnés. Les [règles de masquage](/docs/telemetry/drop-filters-and-scrub-rules#masquer-les-données-sensibles) définies pour lui restent et masquent cette télémétrie comme avant. Pour le retirer de la liste en gardant tout, archivez-le plutôt.

## Dépannage

:::details Un service apparaît deux fois
Deux valeurs de `service.name` ont atteint OneUptime, par exemple depuis deux versions de votre configuration, ou après un renommage d'un seul côté. La télémétrie est rattachée par nom : faites en sorte que chaque instance rapporte le même `service.name`, puis archivez ou supprimez le service dont vous n'avez plus besoin.
:::

:::details Mon service n'est pas dans le catalogue
Vérifiez que sa télémétrie porte un `service.name`. La télémétrie d'un navigateur ou d'une application mobile va plutôt dans Real User Monitoring, et un hôte ou un cluster sans nom de service est rangé sous cet hôte ou ce cluster.
:::

:::details Dernière fois vu est en retard
**Dernière fois vu** est mis à jour environ une fois par minute, pas à chaque lot, et peut donc avoir une minute environ de retard sur la télémétrie en direct.
:::

:::details Un service affiche « Aucune donnée récente »
Rien n'est arrivé de ce service au cours des 30 dernières minutes. C'est normal pour un service qui n'envoie de la télémétrie que lorsqu'il traite des requêtes, quand personne ne l'appelle. S'il devrait traiter des requêtes, vérifiez qu'il tourne, que son exportateur OpenTelemetry atteint OneUptime et qu'il envoie toujours le même `service.name` : un nouveau nom crée un nouveau service.
:::

## Étapes suivantes

:::cards
- [Explorateur de journaux](/docs/telemetry/logs-explorer): Chercher dans les journaux d'un service.
- [Explorateur de traces](/docs/telemetry/traces-explorer): Suivre ses requêtes.
- [Exceptions](/docs/telemetry/exceptions): Trier les erreurs qu'il lève.
- [Règles d'étiquettes et de propriétaires](/docs/configuration/label-and-owner-rules): Donner étiquettes et propriétaires aux nouveaux services.
:::
