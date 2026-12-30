# Référence des commandes

Chaque commande de la CLI `oneuptime`, avec ses arguments, ses options et ses valeurs par défaut. Ajoutez `--help` à n'importe quelle commande pour voir la même chose dans votre terminal.

:::cards
- [Options globales](#options-globales): Les options que prend chaque commande.
- [Connexion et contextes](#connexion-et-contextes): login et les commandes context.
- [Commandes des ressources](#commandes-des-ressources): Les opérations, les champs et les actions de chaque ressource.
- [Autres commandes](#autres-commandes): deploy, dbt upload, dsym upload, data-checks apply, whoami, resources, version et help.
:::

## Les commandes

```mermaid title="Les commandes de la CLI oneuptime"
flowchart LR
    O["oneuptime"] --> L["login"]
    O --> C["context"]
    C --> C1["list<br/>use<br/>current<br/>delete"]
    O --> R["incident, monitor<br/>et chaque ressource"]
    R --> R1["list<br/>get<br/>create<br/>update<br/>delete<br/>count<br/>count-by-group<br/>fields"]
    R --> R2["acknowledge<br/>resolve<br/>start<br/>end<br/>add-note"]
    O --> D["dbt"]
    D --> D1["upload"]
    O --> S["dsym"]
    S --> S1["upload"]
    O --> U["deploy<br/>whoami<br/>resources<br/>version<br/>help"]
```

## Options globales

| Option | Ce qu'elle fait | Par défaut |
| --- | --- | --- |
| `--api-key <key>` | La clé API pour cette commande | `ONEUPTIME_API_KEY`, puis la clé du contexte |
| `--url <url>` | L'adresse de votre OneUptime pour cette commande | `ONEUPTIME_URL`, puis l'URL du contexte |
| `--context <name>` | Le contexte enregistré à utiliser pour cette commande | Le contexte actuel |
| `-o, --output <format>` | `json`, `table`, `wide` ou `yaml` | `table` dans un terminal, `json` dans un pipe |
| `--json` | Équivaut à `-o json` | |
| `-q, --quiet` | Affiche uniquement les identifiants de ressources, un par ligne | |
| `--no-color` | Affiche sans couleurs | Des couleurs, sauf si `NO_COLOR` est défini |
| `-V, --version` | Affiche la version de la CLI | |
| `-h, --help` | Affiche l'aide d'une commande | |

Les options se placent avant ou après la commande : `oneuptime --context staging incident list` et `oneuptime incident list --context staging` font la même chose.

Chaque commande accepte `-o` et `--json` : les tableaux ci-dessous les omettent donc. Une commande dont la réponse est une phrase, comme `delete`, affiche la phrase, sauf si `-o json` ou `--json` demande du JSON : voir [Formats de sortie](/docs/cli/output-formats#json).

## Connexion et contextes

### `oneuptime login`

Vérifie et enregistre une clé API et une adresse comme contexte, et en fait le contexte actif. Voir [Se connecter](/docs/cli/authentication#se-connecter).

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| Argument ou option | Obligatoire | Ce que c'est | Par défaut |
| --- | --- | --- | --- |
| `[api-key]` | Non | Une clé API de votre projet (demandée si omise) | |
| `[instance-url]` | Non | L'adresse de votre OneUptime, comme `https://oneuptime.com` | |
| `--context-name <name>` | Non | Le nom sous lequel enregistrer le contexte | `default` |
| `--api-key-stdin` | Non | Lire la clé API depuis l'entrée standard | |
| `--skip-verify` | Non | Enregistrer les identifiants sans les valider auprès de OneUptime | |

### `oneuptime context list`

Liste les contextes enregistrés ; `*` marque le contexte actuel. Les clés API ne sont jamais listées : le JSON donne pour chaque contexte `name`, `apiUrl` et `isCurrent`.

```bash
oneuptime context list
```

### `oneuptime context use`

Fait d'un contexte enregistré le contexte actuel.

```bash
oneuptime context use <name>
```

| Argument | Obligatoire | Ce que c'est |
| --- | --- | --- |
| `<name>` | Oui | Le nom d'un contexte enregistré |

### `oneuptime context current`

Affiche le nom et l'URL du contexte actuel, et sa clé API masquée sauf ses quatre premiers et quatre derniers caractères.

```bash
oneuptime context current
```

### `oneuptime context delete`

Supprime un contexte enregistré. Si c'était le contexte actuel, le premier contexte restant devient l'actuel.

```bash
oneuptime context delete <name>
```

| Argument | Obligatoire | Ce que c'est |
| --- | --- | --- |
| `<name>` | Oui | Le nom d'un contexte enregistré |

## Commandes des ressources

`<resource>` est la commande d'un type d'enregistrement, tirée du tableau [Ressources](#ressources), comme `incident` ou `monitor`. Une ressource a les opérations que l'API accepte pour elle, la plupart les sept, et `oneuptime <resource> --help` liste les siennes. Voir [Opérations sur les ressources](/docs/cli/resource-operations) pour des exemples.

### `oneuptime <resource> list`

Liste des enregistrements, les plus récents d'abord. Les étiquettes sont plutôt listées par nom, les étiquettes numérotées d'abord (`2. Team` avant `10. Owner`). Les enregistrements que vous ordonnez en les faisant glisser, comme les états d'incident, sont listés dans cet ordre.

```bash
oneuptime <resource> list [--query <json>] [--limit <n>] [--skip <n>] [--sort <json>] [--fields <names>] [--all]
```

| Option | Ce qu'elle fait | Par défaut |
| --- | --- | --- |
| `--query <json>` | Un filtre, en JSON | Chaque enregistrement que la clé peut lire |
| `--limit <n>` | Le nombre maximal d'enregistrements à renvoyer, jusqu'à 10 000 | `10` |
| `--skip <n>` | Combien d'enregistrements passer d'abord | `0` |
| `--sort <json>` | L'ordre, en JSON : `{"<field>":"ASC"}` ou `{"<field>":"DESC"}` | Les plus récents d'abord |
| `--fields <names>` | Les champs à renvoyer, séparés par des virgules ; un champ d'un enregistrement lié après un point, comme dans `currentIncidentState.name` | Chaque champ que la clé peut lire |
| `--all` | Chaque enregistrement qui correspond, 100 à la fois, jusqu'à 100 000, à la place de `--limit` et `--skip`. Enregistrements seulement : la télémétrie n'a pas de `--all` | |

### `oneuptime <resource> get`

Lit un enregistrement.

```bash
oneuptime <resource> get <id> [--fields <names>]
```

| Argument ou option | Obligatoire | Ce que c'est |
| --- | --- | --- |
| `<id>` | Oui | L'ID de l'enregistrement, un UUID |
| `--fields <names>` | Non | Les champs à renvoyer, séparés par des virgules. Par défaut : chaque champ que la clé peut lire |

### `oneuptime <resource> create`

Crée un enregistrement et l'affiche.

```bash
oneuptime <resource> create [--<field> <value>]... [--data <json>] [--file <path>]
```

| Option | Obligatoire | Ce que c'est |
| --- | --- | --- |
| `--<field> <value>` | Les champs qu'une création doit donner | La valeur d'un champ : `--title <text>`, `--incident-severity-id <id>`, `--labels <ids>`. `oneuptime <resource> create --help` les liste. Enregistrements seulement |
| `--data <json>` | Non | L'enregistrement, en JSON |
| `--file <path>` | Non | Un fichier JSON contenant l'enregistrement. Donné avec `--data`, c'est le fichier qui est utilisé |

Les options s'ajoutent à `--data` ou `--file`. Un champ qui nomme une personne par son ID d'utilisateur a aussi une option qui la nomme par son adresse e-mail : `--user-email` à côté de `--user-id`.

### `oneuptime <resource> update`

Modifie les champs que vous donnez.

```bash
oneuptime <resource> update <id> [--<field> <value>]... [--data <json>] [--file <path>]
```

| Argument ou option | Obligatoire | Ce que c'est |
| --- | --- | --- |
| `<id>` | Oui | L'ID de l'enregistrement |
| `--<field> <value>` | Non | Un champ à modifier : `oneuptime <resource> update --help` les liste. Enregistrements seulement |
| `--data <json>` | Non | Les champs à modifier, en JSON |
| `--file <path>` | Non | Un fichier JSON contenant les champs à modifier. Donné avec `--data`, c'est le fichier qui est utilisé |

### `oneuptime <resource> delete`

Supprime un enregistrement. Demande confirmation dans un terminal et exige `--force` ou `-y` en mode non interactif.

```bash
oneuptime <resource> delete <id> [--force] [-y, --yes] [--workflows-run-as <value>] [--workflows-run-as-custom-role-id <id>]
```

| Argument ou option | Obligatoire | Ce que c'est |
| --- | --- | --- |
| `<id>` | Oui | L'ID de l'enregistrement |
| `--force` | Non | Ignorer la confirmation (requis en mode non interactif) |
| `-y, --yes` | Non | Ignorer la confirmation (alias de `--force`) |
| `--workflows-run-as <value>` | Non | Rôles personnalisés uniquement : sous quoi s'exécutent, une fois le rôle supprimé, les flux de travail qui s'exécutent sous ce rôle, `Default` ou `CustomRole`. Un rôle sous lequel s'exécutent des flux de travail n'est supprimé qu'avec cette option |
| `--workflows-run-as-custom-role-id <id>` | Non | Rôles personnalisés uniquement : avec `--workflows-run-as CustomRole`, l'autre rôle personnalisé sous lequel ils s'exécutent |

### `oneuptime <resource> count`

Compte des enregistrements et affiche le nombre.

```bash
oneuptime <resource> count [--query <json>]
```

| Option | Obligatoire | Ce que c'est |
| --- | --- | --- |
| `--query <json>` | Non | Un filtre, en JSON. Sans filtre, chaque enregistrement que la clé peut lire |

### `oneuptime <resource> count-by-group`

Compte les enregistrements selon les valeurs d'un à trois champs, et affiche une ligne pour chaque valeur avec son nombre, les plus grands d'abord, jusqu'à 1 000 lignes.

```bash
oneuptime <resource> count-by-group --group-by <fields> [--query <json>]
```

| Option | Obligatoire | Ce que c'est |
| --- | --- | --- |
| `--group-by <fields>` | Oui | D'un à trois champs, séparés par des virgules, comme `currentIncidentStateId`. `oneuptime <resource> count-by-group --help` liste les champs selon lesquels une ressource se regroupe |
| `--query <json>` | Non | Un filtre, en JSON. Sans filtre, chaque enregistrement que la clé peut lire |

### `oneuptime <resource> fields`

Liste les champs de la ressource : le rôle de chacun, son type, si une création doit le donner, et l'option qui le définit. Elle les lit dans la CLI elle-même, sans clé API ni requête.

```bash
oneuptime <resource> fields
```

### `oneuptime <resource> acknowledge`

Fait passer un incident, une alerte ou un épisode de l'un d'eux à l'état pris en compte de votre projet, comme le fait le bouton du tableau de bord. Un enregistrement déjà pris en compte, ou au-delà, reste tel quel.

```bash
oneuptime <resource> acknowledge <id>
```

| Argument | Obligatoire | Ce que c'est |
| --- | --- | --- |
| `<id>` | Oui | L'ID de l'enregistrement |

### `oneuptime <resource> resolve`

Fait passer un incident, une alerte ou un épisode de l'un d'eux à l'état résolu de votre projet.

```bash
oneuptime <resource> resolve <id>
```

| Argument | Obligatoire | Ce que c'est |
| --- | --- | --- |
| `<id>` | Oui | L'ID de l'enregistrement |

### `oneuptime <resource> start`

Fait passer un événement de maintenance à l'état en cours de votre projet.

```bash
oneuptime <resource> start <id>
```

| Argument | Obligatoire | Ce que c'est |
| --- | --- | --- |
| `<id>` | Oui | L'ID de l'événement |

### `oneuptime <resource> end`

Fait passer un événement de maintenance à l'état terminé de votre projet.

```bash
oneuptime <resource> end <id>
```

| Argument | Obligatoire | Ce que c'est |
| --- | --- | --- |
| `<id>` | Oui | L'ID de l'événement |

### `oneuptime <resource> add-note`

Ajoute une note à un incident, une alerte, un épisode de l'un d'eux ou un événement de maintenance.

```bash
oneuptime <resource> add-note <id> --note <markdown> [--public]
```

| Argument ou option | Obligatoire | Ce que c'est |
| --- | --- | --- |
| `<id>` | Oui | L'ID de l'enregistrement |
| `--note <markdown>` | Oui | La note, en Markdown |
| `--public` | Non | La publie sur les pages de statut de l'enregistrement, où ses abonnés sont prévenus. Incidents, leurs épisodes et maintenances planifiées seulement |

### `oneuptime <resource> breakdown`

`cloud-cost` uniquement. Ce que les clouds ont coûté sur une période, réparti comme **Cloud → Dépenses → Coûts** le répartit, avec la période précédente à côté de chaque ligne : par service, région, compte, ressource, environnement App Platforms, application, valeur d'une étiquette ou groupes d'une vue de coûts. Il lit comme la clé peut lire les coûts. Voir [Rapports et exports](/docs/telemetry/cloud-costs#rapports-et-exports).

```bash
oneuptime <resource> breakdown [--by <dimension>] [--tag-key <key>] [--view <id>] [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--currency <code>] [--basis <basis>] [--no-compare] [--csv]
```

| Option | Obligatoire | Ce que c'est | Par défaut |
| --- | --- | --- | --- |
| `--by <dimension>` | Non | Ce selon quoi répartir les dépenses : `service`, `region`, `account`, `resource`, `environment`, `app`, `tag` ou `group` | `service` |
| `--tag-key <key>` | Avec `--by tag` | L'étiquette dont les valeurs répartissent les dépenses, par exemple `team` | |
| `--view <id>` | Avec `--by group` | La vue de coûts dont les groupes répartissent les dépenses | |
| `--period <period>` | Non | Les jours à lire : `this-month`, `last-month`, `last-week` ou `last-30-days`, selon le calendrier UTC | `this-month` |
| `--start-date <date>` | Non | Le premier jour, par exemple `2026-11-01`, à la place de `--period` | |
| `--end-date <date>` | Non | Le dernier jour, par exemple `2026-11-30`, avec `--start-date` | |
| `--account <id...>` | Non | Uniquement les coûts de ce compte cloud ; répétez-le pour en avoir plusieurs | Tous les comptes |
| `--currency <code>` | Non | La devise, par exemple `USD` | Celle dans laquelle la plupart de vos comptes sont facturés |
| `--basis <basis>` | Non | La base de coût : `billed`, `amortized` ou `net` | Celle du projet |
| `--no-compare` | Non | Laisse de côté la période précédente | |
| `--csv` | Non | Affiche le CSV que donne **Télécharger le CSV** de la page Coûts | |

### `oneuptime <resource> export`

`cloud-cost` uniquement. Chaque coût d'une période sous forme de fichier FOCUS 1.2, pour les outils financiers qui lisent FOCUS. Au plus 93 jours à la fois. Voir [FOCUS](/docs/telemetry/cloud-costs#focus).

```bash
oneuptime <resource> export [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--file <path>]
```

| Option | Obligatoire | Ce que c'est | Par défaut |
| --- | --- | --- | --- |
| `--period <period>` | Non | Les jours à exporter : `this-month`, `last-month`, `last-week` ou `last-30-days` | `last-month` |
| `--start-date <date>` | Non | Le premier jour, par exemple `2026-10-01`, à la place de `--period` | |
| `--end-date <date>` | Non | Le dernier jour, par exemple `2026-12-31`, avec `--start-date` | |
| `--account <id...>` | Non | Uniquement les coûts de ce compte cloud ; répétez-le pour en avoir plusieurs | Tous les comptes |
| `--file <path>` | Non | Écrit le fichier ici | La sortie standard |

### Ressources

Chaque ressource de l'API de OneUptime est une commande, avec les opérations que l'API accepte pour elle, `fields`, et les actions des enregistrements qui en ont :

{{CLI_RESOURCE_COMMANDS}}

La CLI sort en même temps que OneUptime : `oneuptime resources` liste donc les commandes de la version que vous avez installée.

### Requêtes à l'API

Chaque opération est une requête à l'API, avec la clé dans l'en-tête `APIKey`. `<path>` est le chemin d'API de la ressource, donné par `oneuptime resources` : `/incident` pour `incident`, `/on-call-duty-policy` pour `on-call-policy`.

| Opération | Requête | Corps |
| --- | --- | --- |
| `list` | `POST /api/<path>/get-list` | `query`, `select`, `skip`, `limit` et `sort` |
| `get` | `POST /api/<path>/<id>/get-item` | `select` |
| `create` | `POST /api/<path>` | `{"data": ...}` |
| `update` | `PUT /api/<path>/<id>/` | `{"data": ...}` |
| `delete` | `DELETE /api/<path>/<id>/` | Aucun, ou `miscDataProps` avec `--workflows-run-as` |
| `count` | `POST /api/<path>/count` | `query` |
| `count-by-group` | `POST /api/<path>/count-by-group` | `query` et `groupBy` |

Une action lit les états de votre projet et l'enregistrement, puis crée une ligne de la chronologie des états de l'enregistrement, comme le fait le bouton du tableau de bord : `acknowledge` sur un incident crée un `incident-state-timeline`. `add-note` crée un `incident-internal-note`, ou avec `--public` un `incident-public-note`. Une option d'e-mail liste d'abord les membres d'équipe du projet qui ont cette adresse. Quand OneUptime refuse un champ que la clé ne peut pas lire, une liste ou une lecture redemande sans lui.

## Autres commandes

### `oneuptime deploy`

Enregistre un déploiement, ou un autre changement, depuis un pipeline : il est dessiné sur les graphiques du service et lu par OneUptime AI quand il investigue un incident. La commande écrit avec une clé d'ingestion de télémétrie, pas avec une clé API. Voir [Déploiements et changements](/docs/telemetry/change-events).

```bash
oneuptime deploy [--service <name>] [--service-version <version>] [--previous-version <version>] [--commit <sha>] [--repository <url>] [--branch <name>] [--pull-request <number>] [--environment <name>] [--title <title>] [--description <text>] [--type <type>] [--time <time>] [--attribute <key=value...>] [--ingestion-key <key>]
```

| Option | Obligatoire | Ce que c'est | Par défaut |
| --- | --- | --- | --- |
| `--service <name>` | Non | Le service qui a été déployé | Un changement qui concerne tout le projet |
| `--service-version <version>` | Non | La version déployée | |
| `--previous-version <version>` | Non | La version qu'elle a remplacée | |
| `--commit <sha>` | Non | Le commit déployé | |
| `--repository <url>` | Non | Le dépôt où se trouve le commit | |
| `--branch <name>` | Non | La branche déployée | |
| `--pull-request <number>` | Non | La pull request déployée | |
| `--environment <name>` | Non | L'environnement de déploiement | |
| `--title <title>` | Non | Le titre du changement ; un autre type qu'un déploiement en a besoin | `Deploy <version>` |
| `--description <text>` | Non | Les détails du changement | |
| `--type <type>` | Non | Le type de changement, comme `config-change` ou `rollback` | `deployment` |
| `--time <time>` | Non | Quand il a eu lieu, comme `2026-10-19T10:00:00Z` | Maintenant |
| `--attribute <key=value...>` | Non | D'autres attributs, sous la forme `key=value`, un ou plusieurs | |
| `--ingestion-key <key>` | Non | Une clé d'ingestion de télémétrie du projet | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dbt upload`

Envoie les artefacts d'un projet dbt après un build, depuis la CI ou une tâche dbt Cloud, à l'Observabilité des données. Ses modèles apparaissent sur les tables qu'ils construisent, avec leur lignage, ses tests apparaissent à côté des vérifications de OneUptime et peuvent déclencher des alertes, et chaque build est une exécution du pipeline du projet. La commande lit `manifest.json` et `run_results.json` dans le dossier cible de dbt, n'envoie que ce que l'Observabilité des données en lit, et écrit avec une clé d'ingestion de télémétrie, pas avec une clé API. La page Documentation de l'Observabilité des données, dans votre tableau de bord, la montre dans une tâche de CI.

```bash
oneuptime dbt upload [--target-path <dir>] [--manifest <file>] [--run-results <file>] [--project <name>] [--ingestion-key <key>]
```

| Option | Obligatoire | Ce que c'est | Par défaut |
| --- | --- | --- | --- |
| `--target-path <dir>` | Non | Le dossier où dbt a écrit ses artefacts | `target` |
| `--manifest <file>` | Non | Le manifeste à envoyer | `manifest.json` dans le dossier cible |
| `--run-results <file>` | Non | Les résultats d'exécution à envoyer | `run_results.json` dans le dossier cible |
| `--project <name>` | Non | Le nom du projet dbt, nécessaire seulement quand aucun manifeste n'est envoyé | Le projet du manifeste |
| `--ingestion-key <key>` | Non | Une clé d'ingestion de télémétrie du projet | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dsym upload`

Envoie les dSYM d'une application iOS après un build, depuis la CI ou une phase de build Xcode, pour que, dans **Exceptions**, les frames de ses plantages et blocages portent le nom de leur fonction et que ceux-ci soient regroupés par fonction d'une version à la suivante. La commande lit chaque dSYM sur votre machine : un bundle `.dSYM`, un dossier qui en contient, comme le dossier `dSYMs` d'une archive, un zip qui en contient, tel qu'App Store Connect le fournit, ou le fichier DWARF d'un dSYM. Elle n'envoie que l'UUID, l'architecture et les noms de fonctions de chaque binaire, et écrit avec une clé d'ingestion de télémétrie, pas avec une clé API. Un binaire dont les fonctions ont été retirées est ignoré avec un avertissement. Quand OneUptime est occupé et lui demande d'attendre, elle attend le temps demandé, une minute au plus, puis les renvoie ; après le cinquième essai, elle échoue. Voir [Envoyer vos dSYM](/docs/rum/mobile-setup#envoyer-vos-dsym).

```bash
oneuptime dsym upload <paths...> [--app <name>] [--ingestion-key <key>]
```

| Option | Obligatoire | Ce que c'est | Par défaut |
| --- | --- | --- | --- |
| `--app <name>` | Non | L'application à laquelle ils appartiennent, indiquée par son `service.name`, qui est conservé à côté d'eux | |
| `--ingestion-key <key>` | Non | Une clé d'ingestion de télémétrie du projet | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime data-checks apply`

Fait correspondre les contrôles de données du projet à un fichier YAML, afin qu'ils soient conservés dans un dépôt et relus comme du code. Une erreur n'importe où dans le fichier n'applique rien et se termine par une erreur. Le format du fichier est décrit dans [Contrôles et rapprochements](/docs/data-observability/checks).

```bash
oneuptime data-checks apply <file> [--dry-run] [--prune]
```

| Option | Obligatoire | Ce que c'est | Par défaut |
| --- | --- | --- | --- |
| `--dry-run` | Non | Dit ce qui changerait, et ne change rien | Désactivé |
| `--prune` | Non | Supprime les contrôles qu'un apply précédent a créés et que le fichier ne nomme plus | Désactivé |

### `oneuptime whoami`

Affiche l'URL et la clé API que la prochaine commande utilisera, avec la clé masquée, et le contexte d'où elles viennent. Sans `--check`, elle n'appelle pas OneUptime. Voir [Vérifier ce que la CLI va utiliser](/docs/cli/authentication#vérifier-ce-que-la-cli-va-utiliser).

```bash
oneuptime whoami [--check]
```

| Option | Obligatoire | Ce que c'est |
| --- | --- | --- |
| `--check` | Non | Demande à OneUptime s'il accepte la clé, et affiche le projet de la clé, la version de votre OneUptime et celle de la CLI |

### `oneuptime resources`

Liste chaque type d'enregistrement pour lequel la CLI a une commande : sa commande, ses noms au singulier et au pluriel, son type et son chemin d'API, et le total. Le JSON donne pour chacun `name`, `singularName`, `pluralName`, `modelType`, `apiPath`, `operations` et `actions`.

```bash
oneuptime resources [--type <type>] [--search <term>]
```

| Option | Obligatoire | Ce que c'est | Par défaut |
| --- | --- | --- | --- |
| `--type <type>` | Non | `database` pour les enregistrements, `analytics` pour la télémétrie | Les deux |
| `--search <term>` | Non | Filtre les ressources par nom de commande, nom au singulier ou au pluriel, ou chemin d'API | |

### `oneuptime doctor`

Vérifie les identifiants CLI, l'accessibilité du serveur, l'alignement des versions CLI et serveur, l'authentification et, avec une clé API principale, ce qu'ont trouvé les propres vérifications du serveur : les constats que Santé OneUptime liste dans l'Admin Dashboard, depuis `/api/admin/health/doctor`.

```bash
oneuptime doctor [--json]
oneuptime doctor --compose [folder] [--logs] [--since <duration>] [--reference <reference>] [--all] [--fix] [--yes] [--bundle]
oneuptime doctor --kubernetes [-n <namespace>] [-r <release>] [--kube-context <context>] [--logs] [--since <duration>] [--component <component>] [--all]
```

Le contrôle `server-health` échoue quand le serveur liste un constat à corriger, comme PostgreSQL qui ne répond pas, et la commande se termine alors avec le code 1. Il avertit quand un constat mérite seulement un coup d'œil, ou quand l'une des vérifications du serveur n'a pas pu s'exécuter, et il ne réussit que quand le serveur n'a rien trouvé d'anormal. Chaque constat est affiché sous le contrôle avec sa correction. Avec toute autre clé API, le contrôle est ignoré.

Avec `--json`, le contrôle `server-health` a une liste `findings`, chacun avec l'`id` stable du serveur (comme `postgres` ou `setup-email`), `level` (`fix` ou `warn`), `title`, `sentence`, `fix` et `link` (la page de l'Admin Dashboard ou le guide où il se corrige), et une liste `unchecked` des vérifications qui n'ont pas pu s'exécuter, chacune avec `check`, `title` et `sentence`.

Avec `--compose` ou `--kubernetes`, la commande vérifie elle-même une installation, sans clé API. `--compose` exécute les vérifications de `npm run doctor` dans le dossier où OneUptime a été installé avec Docker Compose, celui donné ou le dossier courant : les propres vérifications de ce dossier, donc toujours celles de la version qui y est installée. Il les exécute avec le `node` de votre `PATH`, comme le fait `npm run doctor`. `--kubernetes` vérifie la release Helm que joint `kubectl`, sur tout ordinateur doté de `kubectl`, Windows compris, sans bash, jq ni curl : chaque pod et pourquoi l'un d'eux ne démarre pas ou redémarre sans cesse, les nœuds où ils tournent, le Job migrate d'une mise à niveau, les PersistentVolumeClaims, l'autoscaling, ce que le chart a trouvé dans vos valeurs, ce que OneUptime dit qui ne va pas chez lui, demandé à l'intérieur du pod app, et si l'adresse que l'on ouvre atteint ce OneUptime depuis votre ordinateur avec un certificat auquel celui-ci fait confiance. `--context` y nomme le contexte kubectl, comme le fait `--kube-context`. `diagnose.sh` vérifie toujours les bases de données depuis l'intérieur de leurs pods, l'utilisation des ressources et l'ingress, et écrit le paquet de support.

Les deux modes affichent ce qu'ils ont trouvé, le plus grave d'abord, chaque constat avec sa correction, sous les identifiants que leur donnent `npm run doctor` et `diagnose.sh`, et ce que OneUptime dit qui ne va pas chez lui dans les mêmes mots. Avec `--json`, les deux affichent l'exécution sous la forme d'un seul document JSON d'une seule forme, celle que décrit `Scripts/Install/DoctorReport.schema.json`, dont le `tool` est `npm-run-doctor` pour `--compose` et `oneuptime-doctor` pour `--kubernetes`. Avec `-q`, ils n'affichent rien quand tout va bien, et sinon seulement ce qui demande votre attention. Les deux se terminent avec `0` quand rien n'est à corriger et `1` quand quelque chose l'est. `--compose` ne se termine avec `2` que lorsque le doctor lui-même n'a pas pu s'exécuter ou aller au bout, comme `npm run doctor` : une option qu'il n'accepte pas, un dossier où aucun OneUptime n'est installé, un paquet de support qu'il n'a pas pu écrire, ou une erreur qui lui est propre. Une vérification de OneUptime lui-même qui n'a pas pu s'exécuter y est listée, et ne change pas le code. `--kubernetes` se termine avec `2` quand rien n'est à corriger mais qu'une vérification n'a pas pu s'exécuter, ou qu'aucune n'a pu, comme `diagnose.sh` : il a reçu une option qu'il n'accepte pas, il n'y a pas de `kubectl`, le cluster est injoignable, il ne peut pas dire dans quel namespace OneUptime tourne, Kubernetes n'a pas donné une autorisation dont une vérification a besoin, `kubectl` n'a pas pu lire ce dont une vérification a besoin, `--component` nomme un composant que OneUptime ne fait pas tourner, ou une vérification de OneUptime lui-même n'a pas pu s'exécuter.

| Option | Obligatoire | Ce que c'est | Par défaut |
| --- | --- | --- | --- |
| `--compose [folder]` | Non | Vérifie le OneUptime installé avec Docker Compose dans ce dossier, avec les vérifications de `npm run doctor` | Le dossier courant |
| `--kubernetes` | Non | Vérifie la release Helm de OneUptime que joint `kubectl` | |
| `-n, --namespace <namespace>` | Non | Avec `--kubernetes` : le namespace dans lequel OneUptime tourne | Le namespace des pods étiquetés `appname=oneuptime` |
| `-r, --release <release>` | Non | Avec `--kubernetes` : la release Helm | Lue dans les labels du pod app |
| `--kube-context <context>` | Non | Avec `--kubernetes` : le contexte kubectl à utiliser | Le contexte courant |
| `--component <component>` | Non | Avec `--kubernetes` : ne lit que les journaux de ce composant, comme `app` ou `nginx` | Tous les composants |
| `--all` | Non | Liste aussi les vérifications réussies | |
| `--logs` | Non | Affiche les erreurs que chaque composant a journalisées | |
| `--since <duration>` | Non | Avec `--logs` : jusqu'où remonter, comme `30m`, `6h` ou `2d` | `1h` |
| `--reference <reference>` | Non | Avec `--compose` : affiche les lignes de journal qui nomment la référence donnée par un message d'erreur | |
| `--fix` | Non | Avec `--compose` : propose chaque correction qu'elle peut faire, et la fait quand vous répondez oui | |
| `--yes` | Non | Avec `--fix` : fait chaque correction proposée sans demander | |
| `--bundle` | Non | Avec `--compose` : écrit aussi une archive à joindre à une demande d'assistance. Sur Kubernetes, c'est `diagnose.sh --bundle` qui l'écrit | |

### `oneuptime logs`

Interroge et suit en continu les journaux applicatifs avec des filtres par service, gravité, fenêtre temporelle et recherche de texte.

```bash
oneuptime logs [--service <name>] [--severity <level>] [--since <duration>] [--search <text>] [--limit <n>] [-f, --follow] [--interval <seconds>]
```

| Option | Obligatoire | Ce que c'est | Par défaut |
| --- | --- | --- | --- |
| `--service <name>` | Non | Filtrer par nom de service ou UUID | |
| `--severity <level>` | Non | Filtrer par gravité : `Trace`, `Debug`, `Information`, `Warning`, `Error` ou `Fatal` | |
| `--since <duration>` | Non | Durée relative telle que `15m`, `1h`, `24h`, `7d`, ou horodatage ISO | `1h` |
| `--search <text>` | Non | Filtrer les messages de journal contenant ce texte | |
| `--limit <n>` | Non | Nombre maximal d'entrées de journal par requête | `50` |
| `-f, --follow` | Non | Continuer à récupérer les nouveaux journaux jusqu'à interruption | |
| `--interval <seconds>` | Non | Intervalle d'interrogation en secondes lorsque `--follow` est activé. Après chaque interrogation sans nouveau journal, l'attente double, jusqu'à 30 secondes, puis revient à cet intervalle dès que de nouveaux journaux arrivent | `2` |

### `oneuptime completion`

Génère un script de complétion shell pour `bash`, `zsh`, `fish` ou `powershell`. Le script complète les commandes, les sous-commandes d'une ressource, les options de chaque commande, les formats que prend `-o` et les shells. Après `--context`, `context use` et `context delete`, il propose les contextes enregistrés dans `~/.oneuptime/config.json`, lus au moment où vous complétez, avec `jq`, ou avec `node` là où il n'y a pas de `jq` ; un contexte enregistré après le chargement du script est donc proposé aussi.

```bash
oneuptime completion <shell>
```

| Argument | Obligatoire | Ce que c'est |
| --- | --- | --- |
| `<shell>` | Oui | Shell cible : `bash`, `zsh`, `fish` ou `powershell` |

Chargez le script dans le fichier de démarrage de votre shell :

| Shell | Ligne à ajouter |
| --- | --- |
| bash (`~/.bashrc`) | `eval "$(oneuptime completion bash)"` |
| zsh (`~/.zshrc`) | `eval "$(oneuptime completion zsh)"` |
| fish (`~/.config/fish/config.fish`) | `oneuptime completion fish \| source` |
| PowerShell (`$PROFILE`) | `oneuptime completion powershell \| Out-String \| Invoke-Expression` |

### `oneuptime version`

Affiche la version de la CLI, comme le fait `oneuptime --version`.

```bash
oneuptime version
```

### `oneuptime help`

Affiche l'aide de la CLI, ou celle d'une commande.

```bash
oneuptime help [command]
```

## Variables d'environnement

| Variable | Ce qu'elle fait |
| --- | --- |
| `ONEUPTIME_API_KEY` | La clé API, quand aucune option `--api-key` n'en donne une |
| `ONEUPTIME_URL` | L'adresse de votre OneUptime, quand aucune option `--url` n'en donne une |
| `ONEUPTIME_TELEMETRY_INGESTION_KEY` | La clé d'ingestion de télémétrie avec laquelle `oneuptime deploy`, `oneuptime dbt upload` et `oneuptime dsym upload` écrivent, quand aucune option `--ingestion-key` n'en donne une |
| `NO_COLOR` | Définie avec n'importe quelle valeur, elle désactive les couleurs |

## Fichiers

| Fichier | Ce qu'il contient |
| --- | --- |
| `~/.oneuptime/config.json` | Les contextes enregistrés, leurs clés API et le contexte actuel |

## Codes de sortie

| Code | Signification |
| --- | --- |
| `0` | Cela a fonctionné |
| `1` | Cela a échoué : OneUptime a refusé la requête, ou la commande était erronée |
| `2` | Aucune clé API utilisable : aucune trouvée, non valide, ou sous son offre |
| `3` | Introuvable : OneUptime a répondu `404` |

Voir [Codes de sortie](/docs/cli/scripting#codes-de-sortie) pour des exemples.

## Étapes suivantes

:::cards
- [Vue d'ensemble de la CLI](/docs/cli/index): Installer la CLI et lancer vos premières commandes.
- [Opérations sur les ressources](/docs/cli/resource-operations): Des exemples de chaque opération.
- [Scripts et CI/CD](/docs/cli/scripting): La CLI dans les scripts et les pipelines.
:::
