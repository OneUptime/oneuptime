# Vue d'ensemble de la CLI

La CLI de OneUptime, `oneuptime`, gère votre projet OneUptime depuis un terminal ou un script. Elle liste, lit, crée, modifie, supprime et compte les moniteurs, incidents, alertes, pages de statut et les autres enregistrements que l'API de OneUptime propose, avec une clé API de votre projet.

:::cards
- [Comment fonctionne la CLI](#comment-fonctionne-la-cli): Une commande, les requêtes à l'API qu'elle envoie, et sa réponse.
- [Installer la CLI](#installer-la-cli): Le script d'installation que sert votre OneUptime, ou npm.
- [Lancer vos premières commandes](#lancer-vos-premières-commandes): Enregistrez votre clé API, vérifiez-la, puis listez vos incidents.
- [Les commandes en un coup d'œil](#les-commandes-en-un-coup-dœil): Chaque commande, et la page qui l'explique.
:::

## Comment fonctionne la CLI

La plupart des commandes envoient une requête à l'API REST de OneUptime et affichent la réponse ; une action, comme `acknowledge`, envoie les quelques requêtes qu'envoie le bouton du tableau de bord. La CLI prend la clé API et l'adresse de votre OneUptime dans des options, des variables d'environnement ou un contexte enregistré par `oneuptime login`. La clé décide de ce qu'une commande peut lire et modifier, exactement comme pour l'API.

```mermaid title="Une commande, une requête"
flowchart TB
    T["Votre terminal<br/>ou une tâche de CI"] -->|"oneuptime incident list"| C["CLI oneuptime"]
    K["La clé API et l'URL :<br/>options, environnement<br/>ou un contexte<br/>enregistré"] --> C
    C -->|"POST /api/incident/get-list"| A["API REST de OneUptime"]
    A -->|"les enregistrements<br/>que la clé peut lire,<br/>en JSON"| C
    C -->|"un tableau dans<br/>un terminal,<br/>du JSON dans un pipe"| T
```

Chaque ressource de l'API de OneUptime est une commande, 450 et plus, de `incident` et `monitor` à `status-page-subscriber` et `telemetry-ingestion-key`, chacune avec les opérations que l'API accepte pour elle. La CLI sort en même temps que OneUptime : la CLI de la version de votre OneUptime a donc une commande pour chaque ressource de votre serveur. Lancez `oneuptime resources` pour les lister.

## Avant de commencer

- **Node.js et npm**, dans une version LTS actuelle, pour installer la CLI.
- **Un ordinateur pour lequel la CLI est compilée** : Linux sur x64 ou arm64 avec glibc 2.38 ou plus récente (comme Ubuntu 24.04, Debian 13, Fedora 39 ou RHEL 10 et suivantes), macOS sur Intel ou Apple silicon, ou Windows sur x64. Alpine Linux et les autres systèmes Linux sans glibc ne sont pas encore pris en charge.
- **Une clé API de votre projet.** Créez-en une dans **Paramètres du projet → Avancé → Clés API** avec **Créer : Clé API** : voir [Créer une clé API](/docs/api-reference/api-reference#créer-une-clé-api).
- **Sur OneUptime Cloud, l'offre Growth ou supérieure.** Les clés API d'un projet ne fonctionnent qu'avec elle : voir [Clés API et SCIM sous leur offre](/docs/api-reference/api-reference#clés-api-et-scim-sous-leur-offre).

## Installer la CLI

Chaque OneUptime sert le script d'installation de la CLI de sa propre version : les commandes ci-dessous le téléchargent depuis `https://oneuptime.com`, remplacez donc cette adresse par votre URL sur un OneUptime auto-hébergé. Le script est d'abord enregistré dans `install.sh`, pour que vous puissiez le lire avant de le lancer. Il demande sa version à votre OneUptime, et installe la CLI de la même version avec npm :

```bash
curl -fsSL https://oneuptime.com/install/cli -o install.sh
ONEUPTIME_URL=https://oneuptime.com bash install.sh
```

Ou installez vous-même le paquet `@oneuptime/cli` depuis npm. Il ajoute la commande `oneuptime`, et `--version` affiche la version installée :

```bash
npm install -g @oneuptime/cli
oneuptime --version
```

Pendant l'installation, le paquet télécharge la CLI compilée pour votre ordinateur depuis la version de OneUptime sur GitHub, et la vérifie avec la somme de contrôle que contient le paquet. Derrière un proxy, il passe par le proxy que nomme `HTTPS_PROXY` ou le réglage `https-proxy` de npm, et joint directement les hôtes que liste `NO_PROXY`. Sans accès à GitHub, définissez `ONEUPTIME_CLI_DOWNLOAD_BASE_URL` sur un miroir qui contient les fichiers `oneuptime-cli-*` de la version, ou `ONEUPTIME_CLI_BINARY_PATH` sur une CLI que vous avez compilée vous-même.

La CLI sort en même temps que OneUptime et porte le même numéro de version. Sur un OneUptime auto-hébergé, installez la CLI de la version de votre OneUptime, afin que ses commandes correspondent aux enregistrements de votre serveur :

```bash
npm install -g @oneuptime/cli@<your-oneuptime-version>
```

> [!WARNING]
> Les versions de la CLI antérieures à 14.0.64 s'arrêtent dès leur démarrage, avec une erreur telle que `Cannot find module 'Common/Models/DatabaseModels/Index'`. Installez la 14.0.64 ou une version ultérieure avec `npm install -g @oneuptime/cli@latest`. Sur un OneUptime auto-hébergé antérieur à 14.0.64, [mettez d'abord OneUptime à niveau](/docs/installation/upgrading#comment-faire-la-mise-à-niveau), puis installez la CLI de la version vers laquelle vous l'avez mis à niveau.

## Lancer vos premières commandes

:::steps
### Enregistrer votre clé API

Connectez-vous avec la clé et l'adresse de votre OneUptime. La CLI les enregistre comme un contexte nommé `default` et l'utilise désormais :

```bash
oneuptime login <your-api-key> https://oneuptime.com
```

Elle répond `Logged in successfully. Context "default" is now active.` Sur un OneUptime auto-hébergé, utilisez son adresse à la place de `https://oneuptime.com`.

### Vérifier la clé

```bash
oneuptime whoami --check
```

`login` vérifie la clé auprès de OneUptime avant de l'enregistrer. `--check` l'interroge : il affiche le projet de la clé, la version de votre OneUptime et celle de la CLI, et ce qu'il faut installer quand les deux diffèrent. Si OneUptime refuse la clé, voir [Dépannage](/docs/cli/authentication#dépannage).

### Lister vos incidents

```bash
oneuptime incident list
```

Les dix incidents les plus récents s'affichent sous forme de tableau.

### Voir ce que vous pouvez gérer d'autre

```bash
oneuptime resources
```

La liste montre chaque type d'enregistrement avec lequel vous pouvez travailler, et sa commande, comme `monitor`, `status-page` ou `on-call-policy`. `oneuptime monitor fields` liste les champs d'un moniteur, et les options qui les définissent.
:::

## Les commandes en un coup d'œil

| Commande | Ce qu'elle fait | En savoir plus |
| --- | --- | --- |
| `oneuptime login [api-key] [instance-url]` | Vérifie et enregistre une clé API et une adresse comme contexte | [Authentification](/docs/cli/authentication#se-connecter) |
| `oneuptime context list`, `use`, `current`, `delete` | Liste, change, affiche et supprime les contextes enregistrés | [Authentification](/docs/cli/authentication#contextes) |
| `oneuptime whoami` | Affiche l'URL et la clé API que la prochaine commande utilisera, et avec `--check` si OneUptime accepte la clé | [Authentification](/docs/cli/authentication#vérifier-ce-que-la-cli-va-utiliser) |
| `oneuptime doctor` | Vérifie les identifiants, l'accessibilité du serveur et la correspondance de version de la CLI, et, avec une clé API principale, liste ce qu'ont trouvé les propres vérifications du serveur | [Référence des commandes](/docs/cli/command-reference#oneuptime-doctor) |
| `oneuptime logs` | Interroge ou suit les journaux applicatifs filtrés par service, gravité ou période | [Référence des commandes](/docs/cli/command-reference#oneuptime-logs) |
| `oneuptime completion <shell>` | Affiche un script de complétion shell pour `bash`, `zsh`, `fish` ou `powershell` | [Référence des commandes](/docs/cli/command-reference#oneuptime-completion) |
| `oneuptime deploy` | Enregistre un déploiement, ou un autre changement, pour les graphiques et OneUptime AI | [Déploiements et changements](/docs/telemetry/change-events) |
| `oneuptime data-checks apply` | Fait correspondre les contrôles de données du projet à un fichier de votre dépôt | [Référence des commandes](/docs/cli/command-reference) |
| `oneuptime dbt upload` | Envoie les artefacts d'un projet dbt après un build à l'Observabilité des données | [Référence des commandes](/docs/cli/command-reference#oneuptime-dbt-upload) |
| `oneuptime dsym upload <paths...>` | Envoie les dSYM d'une application iOS après un build, pour que ses plantages et blocages se lisent par fonction | [Configuration mobile](/docs/rum/mobile-setup#envoyer-vos-dsym) |
| `oneuptime <resource> list`, `get`, `create`, `update`, `delete`, `count`, `count-by-group` | Travaille avec un type d'enregistrement | [Opérations sur les ressources](/docs/cli/resource-operations) |
| `oneuptime <resource> fields` | Liste les champs d'une ressource, et les options qui les définissent | [Opérations sur les ressources](/docs/cli/resource-operations#voir-les-champs-dune-ressource) |
| `oneuptime <resource> acknowledge`, `resolve`, `start`, `end`, `add-note` | Fait ce que font les boutons du tableau de bord sur les incidents, les alertes et les maintenances planifiées | [Opérations sur les ressources](/docs/cli/resource-operations#prendre-en-compte-résoudre-et-ajouter-des-notes) |
| `oneuptime <resource> breakdown`, `export` | Répartit les dépenses cloud d'une période, ou les exporte en fichier FOCUS 1.2, pour `cloud-cost` | [Rapports et exports](/docs/telemetry/cloud-costs#rapports-et-exports) |
| `oneuptime resources` | Liste les types d'enregistrements, avec leurs commandes | [Référence des commandes](/docs/cli/command-reference#oneuptime-resources) |
| `oneuptime version` | Affiche la version de la CLI | [Référence des commandes](/docs/cli/command-reference#oneuptime-version) |
| `oneuptime help [command]` | Affiche l'aide d'une commande | [Obtenir de l'aide](#obtenir-de-laide) |

## Options globales

Ces options fonctionnent avec chaque commande, avant ou après elle :

| Option | Ce qu'elle fait |
| --- | --- |
| `--api-key <key>` | La clé API pour cette commande, à la place de celle enregistrée |
| `--url <url>` | L'adresse de votre OneUptime pour cette commande |
| `--context <name>` | Un contexte enregistré pour cette commande, à la place du contexte actuel |
| `-o, --output <format>` | `table`, `json` ou `wide`, `yaml` : voir [Formats de sortie](/docs/cli/output-formats) |
| `--json` | Équivaut à `-o json` |
| `-q, --quiet` | Affiche uniquement les identifiants de ressources, un par ligne |
| `--no-color` | Affiche sans couleurs |
| `-V, --version` | Affiche la version de la CLI |
| `-h, --help` | Affiche l'aide de la commande |

## Obtenir de l'aide

Chaque commande a sa propre aide, avec ses arguments, ses options et ses valeurs par défaut :

```bash
oneuptime --help
oneuptime help incident
oneuptime incident list --help
```

## Étapes suivantes

:::cards
- [Authentification](/docs/cli/authentication): Des contextes pour chaque environnement, et la clé qu'une commande utilise.
- [Opérations sur les ressources](/docs/cli/resource-operations): Lister, lire, créer, modifier, supprimer et compter des enregistrements.
- [Formats de sortie](/docs/cli/output-formats): Des tableaux pour les humains, du JSON pour les scripts.
- [Scripts et CI/CD](/docs/cli/scripting): Codes de sortie, jq et pipelines.
- [CLI pour les agents IA](/docs/cli/ai-agents): Quand un agent lance la CLI, et quand il utilise le serveur MCP.
- [Référence des commandes](/docs/cli/command-reference): Chaque commande, option et valeur par défaut.
:::
