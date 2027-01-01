# Serveur MCP

Le serveur MCP de OneUptime permet à un assistant IA de travailler directement avec votre projet OneUptime. Connectez Claude, Cursor, VS Code avec GitHub Copilot ou tout autre client du Model Context Protocol (MCP), et demandez-lui d'examiner un incident, d'interroger des logs et des traces, d'accuser réception d'une alerte ou de configurer un moniteur : il appelle les outils de OneUptime avec vos autorisations, ou celles d'une clé API.

:::cards
- [Connecter un client](#connecter-un-client): Donnez à votre client l'adresse du serveur, puis connectez-vous.
- [Se connecter avec OneUptime](#se-connecter-avec-oneuptime): Ce qu'un client connecté peut faire, et comment le déconnecter.
- [Obtenir votre clé API](#obtenir-votre-clé-api): Pour un agent qui tourne sans surveillance.
- [Dépannage](#dépannage): Problèmes de connexion, d'autorisations et de liaison.
:::

Cette page traite des assistants IA qui se connectent à OneUptime. Pour que OneUptime AI utilise plutôt les outils d'autres serveurs MCP, comme ceux d'AWS ou de GitHub, voir [Serveurs MCP externes](/docs/ai/external-mcp-servers).

## Fonctionnement

Le serveur MCP fait partie de chaque instance OneUptime, à `/mcp` sur la même adresse que le tableau de bord, et utilise le transport streamable HTTP. Il n'y a rien à installer.

- **OneUptime Cloud** : `https://oneuptime.com/mcp`
- **Auto-hébergé** : `https://your-oneuptime-domain.com/mcp`

```mermaid title="Comment un client atteint votre projet"
flowchart TB
    C["Votre client MCP :<br/>Claude, Cursor,<br/>VS Code"] -->|"HTTP vers /mcp"| M["Le serveur MCP<br/>de OneUptime"]
    M --> W{"Comment<br/>le client<br/>s'identifie-t-il ?"}
    W -->|"il s'est<br/>connecté"| P["En votre<br/>nom, dans<br/>le projet choisi"]
    W -->|"une clé API"| K["En tant<br/>que la clé,<br/>dans son projet"]
    W -->|"ni l'un<br/>ni l'autre"| U["Seulement<br/>les outils<br/>des pages<br/>de statut<br/>publiques"]
    P --> A["L'API de<br/>OneUptime,<br/>avec exactement<br/>ces autorisations"]
    K --> A
```

Le serveur est sans état : il n'émet aucun identifiant de session et chaque requête se suffit à elle-même, si bien qu'il fonctionne derrière des répartiteurs de charge et avec plusieurs réplicas.

## Ce que couvrent les outils

- **Moniteurs** : créer et configurer des moniteurs, vérifier leur état et consulter leur historique.
- **Réponse aux incidents** : créer des incidents, en accuser réception et les résoudre, ajouter des notes internes ou publiques, et les suivre jusqu'à leur résolution.
- **Alertes** : accuser réception des alertes et les résoudre, ajouter des notes, et gérer les états et les gravités des alertes.
- **Équipes et astreinte** : gérer les équipes et les politiques d'astreinte.
- **Pages de statut** : gérer les pages de statut et publier des annonces.
- **Maintenance planifiée** : créer et gérer des événements de maintenance.
- **Télémétrie** : interroger les logs, les métriques, les traces, les exceptions, les logs de moniteurs, les événements de sécurité et plus encore, en lecture seule.

Il existe des outils de création, de lecture, de liste, de mise à jour, de suppression et de comptage pour 68 types d'enregistrements, des outils de liste et de comptage pour 9 types de télémétrie, et des outils conçus pour la réponse aux incidents. Un type d'enregistrement sans aucun champ modifiable une fois créé, comme le lien d'un incident avec une alerte, n'a pas d'outil de mise à jour. Les outils en lecture seule portent `readOnlyHint` et tout outil qui modifie quelque chose porte `destructiveHint`, si bien qu'un client peut lancer seul les appels en lecture seule et vous demander avant toute modification. `openWorldHint` signale les outils qui vont au-delà de votre projet : les outils des pages de statut publiques ; les modifications affichées sur une page de statut et envoyées à ses abonnés, comme un nouvel incident, un changement de son état ou une note publique ; les invitations, envoyées par e-mail à des personnes qui ne font pas forcément encore partie de votre projet ; et les outils qui créent ou modifient un moniteur, un entrepôt de données ou un outil de BI, puisque OneUptime contacte ensuite l'adresse que vous lui donnez. Un appel d'outil en échec revient comme résultat d'outil (`isError: true`) avec un `statusCode`, les détails et une suggestion, et non comme une erreur du protocole MCP, si bien que l'agent peut lire l'échec et se corriger. Par défaut, `tools/list` renvoie l'ensemble sélectionné `core` (jusqu’à 60 outils) afin que les clients IDE restent dans leurs limites ; ajoutez `?toolsets=core,incidents,monitors,telemetry` ou `?toolsets=all` pour choisir les groupes listés. Les champs de date et de couleur acceptent des chaînes ISO-8601 simples (`"2026-07-04T00:00:00Z"`) et des codes hexadécimaux (`"#ff0000"`) en plus des objets typés.

## Avant de commencer

- Une instance OneUptime : OneUptime Cloud ou auto-hébergée.
- Un client MCP, comme Claude Code, Claude, VS Code avec GitHub Copilot ou Cursor.
- Un compte OneUptime pour vous connecter, ou une clé API OneUptime pour un agent qui tourne sans surveillance. Les outils des pages de statut publiques n'ont besoin ni de l'un ni de l'autre.
- Sur OneUptime Cloud, le plan Growth ou supérieur : la connexion d'un client MCP est disponible avec les mêmes plans que les clés API.

## Connecter un client

Donnez au client l'adresse du serveur et rien d'autre. La première fois qu'il a besoin de vos données, il ouvre OneUptime dans votre navigateur pour que vous vous connectiez (voir [Se connecter avec OneUptime](#se-connecter-avec-oneuptime)). Sur une instance auto-hébergée, utilisez `https://your-oneuptime-domain.com/mcp` à la place de `https://oneuptime.com/mcp`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp
```
Exécutez ensuite `/mcp` dans Claude Code et choisissez **oneuptime** pour vous connecter.
@tab Claude
Dans Claude, ouvrez **Customize → Connectors**, choisissez **Add custom connector** et saisissez `https://oneuptime.com/mcp`. Claude vous demande de vous connecter à OneUptime la première fois qu'il a besoin de vos données.
@tab VS Code
Ajoutez ceci à votre configuration MCP (voir [VS Code avec GitHub Copilot](#vs-code-avec-github-copilot) pour savoir où elle se trouve). VS Code ouvre OneUptime pour que vous vous connectiez quand vous démarrez le serveur :
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab ChatGPT
Dans ChatGPT, ouvrez Paramètres > Applications et connecteurs, choisissez Créer et saisissez `https://oneuptime.com/mcp`. ChatGPT vous demande de vous connecter à OneUptime la première fois qu'il a besoin de vos données.
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp
```
Exécutez ensuite `codex mcp login oneuptime` pour vous connecter.
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp"
    }
  }
}
```
:::

Tout autre client qui prend en charge l'autorisation MCP fonctionne de la même façon : donnez-lui l'adresse et il découvre tout le reste. Voir [Se connecter (OAuth 2.1)](#se-connecter-oauth-21) pour le protocole.

Le tableau de bord propose aussi ces étapes, avec l'adresse de votre instance déjà renseignée : **Paramètres du projet → IA → Serveur MCP**. Et depuis n'importe quelle ressource (un moniteur, un incident, une page de statut, etc.), dépliez **Développeurs** dans son menu latéral et choisissez **Assistants IA** : cette page suggère aussi des prompts qui nomment la ressource et son ID, pour que l'assistant la trouve tout de suite. Pour une ressource pour laquelle le serveur MCP n'a pas encore d'outils, comme un groupe de moniteurs, la page montre comment un assistant capable d'exécuter des commandes peut travailler avec elle par l'API REST.

## Se connecter avec OneUptime

Le moyen le plus simple de se connecter est de donner à votre client MCP l'adresse du serveur et rien d'autre. La première fois que le client a besoin de vos données, il ouvre une page OneUptime dans votre navigateur :

:::steps
1. Connectez-vous à OneUptime, si ce n'est pas déjà fait.
2. Choisissez le projet dans lequel le client doit travailler.
3. Choisissez **Lecture et écriture** ou **Lecture seule**.
4. Cliquez sur **Autoriser**.
:::

Le client agit alors en votre nom dans ce projet. Il n'y a aucune clé API à créer, copier ou renouveler, et rien de secret n'est stocké dans un fichier de configuration.

Ce qu'un client connecté peut faire :

- **Il a vos autorisations, jamais plus.** Ce que vos équipes vous permettent dans le projet est ce que le client peut faire. Si votre rôle change ou si vous quittez le projet, cela s'applique dès la requête suivante du client. Quitter le projet déconnecte aussi le client : son autorisation est supprimée, et vous le reconnectez si vous rejoignez de nouveau le projet.
- **Lecture seule veut dire lecture seule.** Un client autorisé en lecture seule peut utiliser les outils `get_`, `list_` et `count_`. Les outils qui créent, mettent à jour, suppriment, accusent réception ou résolvent sont refusés, par le serveur MCP et par l'API OneUptime derrière lui. Vous ne pouvez jamais donner à un client plus d'accès qu'il n'en a demandé.
- **Il vaut pour un seul projet.** Pour utiliser un deuxième projet, connectez de nouveau le client et choisissez ce projet.
- **Il ne fonctionne que par le serveur MCP.** Le jeton d'accès du client est accepté par le point de terminaison MCP et nulle part ailleurs. Il ne peut pas servir à appeler directement l'API REST de OneUptime.
- **Les administrateurs de l'instance n'ont aucun traitement de faveur.** Un client connecté par un administrateur principal a ce que les équipes de cette personne lui accordent dans le projet, pas un accès à toute l'instance.

### Gérer les clients connectés

Chaque client connecté par connexion est listé dans **Paramètres du projet → IA → Serveur MCP**, sous **Clients MCP connectés**, avec la personne qui l'a connecté, ce qu'il peut faire et sa dernière utilisation. Vous voyez les clients que vous avez connectés ; les Propriétaires du projet et les Administrateurs du projet voient ceux de tout le monde.

Cliquez sur **Déconnecter** pour déconnecter un client. Il cesse de fonctionner immédiatement.

Un client reste connecté tant qu'il est utilisé. Un client qui n'a pas servi depuis 30 jours doit se reconnecter.

### Contrôler qui peut connecter des clients

Par défaut, tout membre du projet peut connecter un client MCP. Pour l'interdire aux membres d'une équipe, ouvrez la page **Autorisations** de l'équipe, ouvrez **Plus de paramètres** en bas et ajoutez l'autorisation **Authorize MCP Client** sous **Bloquer les autorisations**. Les clients que ces membres avaient déjà connectés cessent de fonctionner immédiatement.

Si le projet exige l'authentification unique, connectez-vous au projet avec le SSO dans votre navigateur avant d'autoriser un client. La connexion du client dure aussi longtemps que cette session SSO ; quand elle expire, ou que le fournisseur SSO avec lequel vous vous êtes connecté est désactivé ou supprimé, connectez de nouveau le client.

Sur OneUptime Cloud, la connexion d'un client MCP est disponible avec les mêmes plans que les clés API (Growth et au-delà).

Dans l'Enterprise Edition, chaque modification faite par un client connecté est enregistrée dans le journal d'audit au nom de la personne qui l'a connecté, avec le nom du client. Les modifications faites avec une clé API indiquent le nom de la clé.

## Obtenir votre clé API

Utilisez une clé API pour un agent qui tourne sans surveillance, comme une tâche planifiée ou un pipeline de CI, où personne n'est là pour se connecter.

:::steps
### Créer la clé

Allez dans **Paramètres du projet → Avancé → Clés API** et cliquez sur **Créer : Clé API**. Donnez-lui un nom, comme "MCP Server".

### Choisir ce qu'elle peut faire

Sous **Accès**, choisissez **Lecteur** pour un agent qui ne fait que lire, ou **Administrateur du projet** pour un agent qui crée, met à jour et supprime aussi (voir [Autorisations des clés API](#autorisations-des-clés-api)).

### Copier la clé

Cliquez sur **Créer : Clé API**. OneUptime n'affiche la clé qu'une seule fois, dans la boîte de dialogue **Copiez votre clé API** : copiez-la avant d'appuyer sur **Terminé**.
:::

Les clés API appartiennent à un projet : le serveur MCP prend le projet dans la clé, si bien que les outils de création n'ont jamais besoin d'un argument `projectId`.

> [!WARNING]
> Ne donnez jamais une clé maître à un agent IA. Une clé API maître de OneUptime est aussi acceptée dans cet en-tête et donne un accès administrateur à toute l'instance. Utilisez toujours une clé API de projet avec le minimum dont l'agent a besoin : une clé en lecture seule suffit pour tous les outils `get_`, `list_` et `count_`.

## Se connecter avec une clé API

Envoyez la clé dans l'en-tête `x-api-key`. Une requête qui porte une clé API n'est jamais invitée à se connecter. Sur une instance auto-hébergée, utilisez votre propre domaine à la place de `oneuptime.com`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Claude Desktop
Ajoutez ceci à `claude_desktop_config.json`, dans `~/Library/Application Support/Claude/` sur macOS, `%APPDATA%\Claude\` sur Windows ou `~/.config/Claude/` sur Linux :
```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab VS Code
La variable d'entrée avec `"password": true` demande la clé au démarrage du serveur, au lieu de la garder en clair :
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "${input:oneuptime-api-key}"
      }
    }
  },
  "inputs": [
    {
      "type": "promptString",
      "id": "oneuptime-api-key",
      "description": "OneUptime API Key",
      "password": true
    }
  ]
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab ChatGPT
```json
{
  "url": "https://oneuptime.com/mcp",
  "headers": {
    "x-api-key": "your-api-key-here"
  }
}
```
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
:::

## VS Code avec GitHub Copilot

VS Code 1.99 et les versions ultérieures prennent en charge nativement les serveurs MCP dans GitHub Copilot Chat.

:::steps
### Vérifier ce qu'il vous faut

VS Code 1.99 ou ultérieur, avec l'extension GitHub Copilot installée et connectée, et GitHub Copilot Chat activé.

### Ouvrir la configuration MCP

Appuyez sur `Ctrl+Shift+P` (`Cmd+Shift+P` sur macOS), tapez "MCP: Open User Configuration" et appuyez sur Entrée. Cela ouvre, ou crée, le fichier `mcp.json`. Pour un seul espace de travail, créez plutôt `.vscode/mcp.json` dans celui-ci.

### Ajouter OneUptime

Collez la configuration VS Code ci-dessus : celle sans clé, pour vous connecter, ou celle avec une clé API.

### Démarrer le serveur

Appuyez sur `Ctrl+Shift+P` (`Cmd+Shift+P` sur macOS), tapez "MCP: List Servers" et choisissez **oneuptime** pour le démarrer. VS Code vous demande la première fois de faire confiance au serveur, puis de vous connecter ou de saisir votre clé API.

### Interroger Copilot

Ouvrez GitHub Copilot Chat en mode agent et demandez par exemple "Quels moniteurs ai-je dans OneUptime ?", "Montre-moi les incidents récents" ou "Crée un nouveau moniteur pour https://example.com".
:::

## Authentification

Le serveur MCP fonctionne de trois façons.

### Outils publics (sans authentification)

Sans clé API ni connexion, un client peut utiliser les outils publics :

- **`oneuptime_help`** : aide et conseils sur les outils MCP de OneUptime
- **`oneuptime_list_resources`** : les ressources et ce que vous pouvez faire avec chacune
- **`oneuptime_describe_resource`** : les champs d'une ressource, et comment filtrer, trier et sélectionner sur ces champs
- **`search_docs`**: rechercher dans la documentation intégrée de OneUptime
- **`read_docs`**: lire une page de documentation complète en Markdown
- **`get_public_status_page_overview`** : la vue d'ensemble d'une page de statut publique
- **`get_public_status_page_incidents`** : les incidents d'une page de statut publique
- **`get_public_status_page_scheduled_maintenance`** : ses événements de maintenance
- **`get_public_status_page_announcements`** : ses annonces

Les outils des pages de statut publiques prennent l'ID d'une page de statut (un UUID) ou son nom de domaine. Pour n'utiliser qu'eux, connectez-vous avec l'adresse et sans identifiants :

```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```

Les propriétaires d'une page de statut peuvent désactiver l'accès MCP pour cette page : sur la page de statut, ouvrez **Partage et rapports** dans la section **Avancé** de son menu latéral, ouvrez l'onglet **MCP** et désactivez **Activer le serveur MCP**. L'interrupteur s'enregistre dès qu'il est basculé. L'accès MCP est activé par défaut. Tant qu'il est désactivé, les quatre outils `get_public_status_page_*` renvoient une erreur pour cette page de statut ; le site web de la page de statut, son flux RSS et son API JSON publique ne sont pas touchés, et les outils de page de statut qui demandent une connexion (`get_status_page`, `list_status_pages`, etc.) continuent de fonctionner pour le projet de la page.

### Se connecter (OAuth 2.1)

Tout autre outil doit savoir qui appelle. Un client qui n'envoie aucun identifiant et appelle l'un d'eux reçoit `401 Unauthorized` avec un en-tête `WWW-Authenticate` qui pointe vers les métadonnées de ressource protégée du serveur. C'est le signal auquel un client MCP réagit pour vous connecter ; `initialize`, `tools/list` et les outils publics ne le demandent jamais.

Le serveur implémente la [spécification d'autorisation de MCP](https://modelcontextprotocol.io/specification/latest/basic/authorization) :

- **Flux** : authorization code OAuth 2.1 avec PKCE (`S256` uniquement). Les jetons d'accès sont envoyés comme `Authorization: Bearer`.
- **Découverte** : métadonnées de ressource protégée (RFC 9728) et métadonnées du serveur d'autorisation (RFC 8414). L'émetteur et la ressource sont tous deux `https://<host>/mcp`.
- **Identité du client** : un Client ID Metadata Document (l'ID client est une URL `https` que le serveur récupère), ou l'enregistrement dynamique de clients (RFC 7591). Aucun client n'a besoin d'être enregistré par un administrateur.
- **Portées** : `mcp:read` pour les outils `get_`, `list_` et `count_` ; `mcp:write` ajoute tous les outils qui modifient quelque chose et inclut `mcp:read`. Un jeton en lecture seule qui appelle un outil d'écriture reçoit `403` avec `error="insufficient_scope"`.
- **Durée de vie des jetons** : un jeton d'accès dure une heure. Un jeton de rafraîchissement dure 30 jours et est remplacé à chaque utilisation ; utiliser un jeton de rafraîchissement déjà remplacé met fin à la connexion.
- **Indicateurs de ressource** (RFC 8707) : un jeton est émis pour `https://<host>/mcp` et n'est accepté nulle part ailleurs.
- **Révocation** (RFC 7009) : révoquer l'un ou l'autre jeton met fin à la connexion.

### Clé API

Un agent qui tourne sans surveillance envoie une clé API OneUptime dans l'un de ces en-têtes :

- `x-api-key` : votre clé API OneUptime
- `Authorization` : un jeton bearer avec votre clé API (par ex. `Bearer your-api-key-here`)

Le schéma `Bearer` n'est pas sensible à la casse. Une requête qui porte une clé API n'est jamais invitée à se connecter.

Sur OneUptime Cloud, les clés API ne fonctionnent que tant que le projet est sur **Growth** ou au-delà. En dessous, chaque outil qui a besoin de la clé répond `402` avec un message qui nomme le plan, et l'agent reçoit la consigne de ne pas réessayer. Rien n'est supprimé : la clé refonctionne telle quelle dès que le projet revient sur Growth, sans rien à reconnecter. Un client connecté par connexion agit en tant que personne et continue de fonctionner ([Clés API et SCIM en dessous de leur plan](/docs/api-reference/api-reference#clés-api-et-scim-sous-leur-offre)).

## Points de terminaison disponibles

| Point de terminaison | Méthode | Description |
| --- | --- | --- |
| `/mcp` | POST | Requêtes JSON-RPC pour les appels d'outils et les autres opérations |
| `/mcp` | GET | Sans en-tête SSE `Accept` : une courte description JSON du serveur. Avec un tel en-tête : `405`, car le serveur sans état n'offre pas de flux SSE autonome (les clients qui suivent la spécification continuent sans lui) |
| `/mcp` | DELETE | Ne fait rien : le serveur est sans état, il n'y a donc aucune session à terminer |
| `/mcp/health` | GET | Vérification de l'état |
| `/mcp/tools` | GET | La liste des outils, en REST simple |

Les clients MCP qui se connectent utilisent aussi les points de terminaison OAuth ci-dessous. Un client les trouve tout seul ; ils sont listés pour ceux qui écrivent un client ou configurent un proxy.

| Point de terminaison | Méthode | Description |
| --- | --- | --- |
| `/mcp/.well-known/oauth-protected-resource` | GET | Métadonnées de ressource protégée (RFC 9728). Aussi à `/.well-known/oauth-protected-resource/mcp` |
| `/.well-known/oauth-authorization-server/mcp` | GET | Métadonnées du serveur d'autorisation (RFC 8414). Aussi à `/mcp/.well-known/oauth-authorization-server` |
| `/mcp/oauth/authorize` | GET | Point de terminaison d'autorisation : là où le client envoie votre navigateur pour vous connecter |
| `/mcp/oauth/token` | POST | Point de terminaison de jeton : échange un code d'autorisation ou un jeton de rafraîchissement |
| `/mcp/oauth/register` | POST | Enregistrement dynamique de clients (RFC 7591) |
| `/mcp/oauth/revoke` | POST | Révocation de jetons (RFC 7009) |

Pour vérifier que le serveur tourne, et lister ses outils :

```bash
curl https://oneuptime.com/mcp/health
curl https://oneuptime.com/mcp/tools
```

## Outils de réponse aux incidents

En plus des outils pour chaque type d'enregistrement, le serveur a des outils conçus pour répondre aux incidents et aux alertes :

- **`acknowledge_incident`** / **`resolve_incident`** : faire passer un incident à l'état Acknowledged ou Resolved du projet, comme le fait le bouton du tableau de bord
- **`acknowledge_alert`** / **`resolve_alert`** : la même chose pour les alertes
- **`add_incident_note`** : ajouter une note à un incident avec `visibility: "internal"` (seules les personnes qui peuvent voir l'incident, par défaut) ou `visibility: "public"` (publiée sur la page de statut). Le Markdown est pris en charge
- **`add_alert_note`** : ajouter une note interne à une alerte

Une boucle typique : `list_incidents` → `acknowledge_incident` → enquêter avec `list_logs` → `add_incident_note` (publique) → `resolve_incident`.

L'outil **`oneuptime_whoami`** renvoie le projet auquel appartiennent vos identifiants (son ID et son nom). Pour un client connecté par connexion, il indique aussi sous quel compte il est connecté et s'il peut faire des modifications. C'est un bon premier appel pour qu'un agent se repère, et comme les outils de création prennent `projectId` dans les identifiants, l'agent n'a jamais à passer d'ID de projet.

L'outil **`get_setup_health`** vérifie ce qui est mal configuré ou manquant dans le projet (moniteurs sans politique d'astreinte, méthodes de notification non vérifiées, sondes déconnectées, pages de statut sans moniteurs) et renvoie la correction recommandée pour chaque constat. Il ne modifie rien. Il répond à un client connecté par connexion, comme la page Santé de la configuration répond à un membre du projet, et refuse une clé API.

L’outil **`oneuptime_call_read_tool`** exécute tout outil de projet en lecture seule découvert via `oneuptime_list_resources` — comme `list_security_events`, `get_runbook` ou `get_data_table_lineage` — même lorsqu’il ne figure pas directement dans l’ensemble par défaut `core`. Passez `tool` et un objet optionnel `arguments`. Il ne modifie rien et refuse les outils d’écriture ; connectez-vous avec `?toolsets=all` ou un ensemble de domaine pour appeler des outils d’écriture hors de `core`.

L'outil **`get_data_table_freshness`** indique à un agent si une table que Data Observability surveille est à jour avant qu'il n'utilise ses données : à jour ou en retard selon le rythme propre de la table, quand elle a changé pour la dernière fois, ses alertes ouvertes, et comment s'est passée la dernière exécution de chaque pipeline qui l'écrit. Passez `table` sous la forme `schema.table`, du seul nom de la table ou de son ID. Il ne modifie rien.

L'outil **`get_data_table_lineage`** indique à un agent à partir de quoi une table surveillée est construite et ce qui est construit à partir d'elle, avant qu'il ne modifie la table ou ne se fie à ses données : les tables en amont et en aval qui sont en retard, supprimées, qui ont des alertes ouvertes ou dont le pipeline a échoué à sa dernière exécution, les plus proches d'abord, chacune avec le nombre d'étapes qui l'en séparent, puis les autres, les pipelines qui chargent ses sources depuis l'extérieur et les tableaux de bord BI construits dessus. Il va jusqu'à trois étapes de chaque côté, ou jusqu'à cinq avec `depth`. Passez `table` comme pour `get_data_table_freshness`. Il ne modifie rien.

L'outil **`oneuptime_move_in_list`** déplace une ligne d'une liste ordonnée, comme une sévérité d'incident, un état d'incident ou un statut de moniteur, à la place d'une autre ligne, comme le fait un glisser-déposer dans le tableau de bord : les lignes intermédiaires se décalent d'une place, et il répond avec chaque ligne dont le numéro a changé. Passez `resource` (comme `Incident Severity`), l'`id` de la ligne et `placeOfId`, l'ID de la ligne dont elle prend la place. Écrire le numéro d'une ligne avec son outil `update_` ne place que cette ligne, à côté de toute ligne qui a déjà ce numéro.

## Outils d'investigation

Ces outils permettent de savoir ce qui s'est passé dans votre projet, à partir de sa télémétrie, de son infrastructure, de ses incidents et de ses alertes, de ses moniteurs et de ses SLO, et des personnes qui ont été alertées. Ils ne modifient rien, une connexion en lecture seule peut donc aussi les utiliser :

- **`lookup_context`** : les services du projet, les noms de ses métriques et les attributs que porte sa télémétrie, pour que les autres outils soient appelés avec les noms exacts
- **`search_logs`** / **`log_histogram`** : les lignes de logs qui correspondent, et combien il y en a de chaque gravité au fil du temps
- **`get_trace`** / **`query_traces`** : les spans d'une trace sous forme d'arbre, ainsi que la durée des opérations et la fréquence de leurs échecs
- **`query_metrics`** : une métrique au fil du temps, sous forme d'un seul nombre ou d'une série pour chaque valeur d'un attribut
- **`baseline_anomaly`** : si une métrique est normale pour cette heure de la semaine, d'après ses semaines précédentes
- **`top_exceptions`** : les exceptions ouvertes les plus fréquentes, quand chacune a été vue pour la première et la dernière fois, et à quel endroit du code elle s'est produite
- **`get_profile_hotspots`** / **`compare_profiles`** / **`get_profile_function`** : où un service profilé dépense son temps CPU ou sa mémoire, ce qui en a pris davantage après un changement, et la part qu'en prend une fonction donnée
- **`recent_changes`** : les déploiements, les changements dans les comptes cloud connectés, les nouvelles exceptions, les moniteurs tombés en panne ou rétablis et les maintenances, en une seule liste, les plus récents d'abord
- **`get_change_details`** : un changement de `recent_changes`, désigné par son `changeId` : son service, sa version, son commit et son environnement, et, pour un déploiement dont le commit se trouve dans un dépôt connecté à OneUptime sur GitHub, GitLab, Forgejo ou Gitea que vous pouvez lire, les commits livrés depuis le déploiement précédent du service, avec leurs pull requests ou demandes de fusion et les fichiers touchés
- **`query_feature_flag_impact`** : si une variante d'un feature flag que nomme votre télémétrie (`feature_flag.*` d'OpenTelemetry) a fait moins bien que la référence du flag : son taux d'erreur des spans, sa latence p99, ses exceptions par span et ses sessions RUM avec une erreur, les régressions d'abord
- **`find_code_for_exception`** : pour une exception de `top_exceptions`, le dépôt connecté à OneUptime où se trouve son code, et les fichiers et les lignes que nomme sa stack trace, en indiquant pour chacun si `read_code_file` l'ouvre
- **`search_code`** / **`read_code_file`** : les chemins des fichiers d'un dépôt connecté à OneUptime, trouvés par une partie de leur nom, et les lignes d'un fichier, numérotées, sur la branche principale du dépôt, sur une autre branche ou à un commit donné, les valeurs qui ressemblent à des secrets ou à des données personnelles étant masquées
- **`query_incidents`** / **`query_alerts`** : les incidents ou les alertes ouverts, ou les plus récents, avec leur état, leur gravité et leurs propriétaires ; ou l'un d'eux en entier, par son ID
- **`search_incidents`** / **`search_alerts`** : les incidents ou les alertes passés qui parlent de ce qui s'est passé, quels que soient les mots, les plus proches d'abord
- **`get_incident_timeline`** / **`get_alert_timeline`** : ce qui a été fait pour l'un d'eux, quand et par qui : ses changements d'état, ses notes et son fil d'activité
- **`get_ai_investigation`** : ce qu'a trouvé l'investigation de OneUptime AI sur l'un d'eux : l'analyse de la cause racine publiée dans la chronologie, comment se sont passées ses dernières exécutions, ou pourquoi aucune n'a encore eu lieu
- **`query_monitors`** : les moniteurs avec leur statut, ceux en panne d'abord, ou l'un d'eux avec ses propriétaires et la date du dernier changement de son statut
- **`query_slos`** : les SLO avec leur résultat à leur dernière évaluation, ou l'un d'eux avec ses règles et sa politique de budget d'erreur
- **`query_on_call_policies`** / **`get_on_call_status`** / **`query_on_call_pages`** : qui chaque politique d'astreinte alerte, qui est d'astreinte en ce moment, ainsi que les alertes d'astreinte envoyées et les personnes qui les ont prises en compte. Chacun ne peut savoir que pour lui-même s'il a été prévenu : connecté, vous voyez donc si vous l'avez été, et `query_on_call_pages` est refusé à une clé API
- **`query_runbooks`** : les runbooks, ou l'un d'eux avec ce que fait chaque étape et comment se sont passées ses dernières exécutions
- **`query_rum_applications`** / **`query_rum_web_vitals`** : les applications que les gens utilisent et si chacune envoie des données, et en combien de temps s'affichent les pages de l'une d'elles, par rapport à la période précédente
- **`query_ai_insights`** : les signes avant-coureurs que OneUptime AI a trouvés dans la télémétrie (exceptions nouvelles ou en forte hausse, pics de logs d'erreurs, traces plus lentes, métriques qui dérivent), les plus récents d'abord, avec le résultat du tri de chacun ; ou l'un d'eux avec ses preuves
- **`list_ai_insights`** : les mêmes analyses, telles que les liste l'ensemble closed-loop : aussi par gravité, type et verdict, avec les exécutions de l'IA qui ont trié et corrigé chacune et un lien vers chacune, ou l'une d'elles avec ses preuves
- **`list_auto_remediation_suggestions`** : les correctifs que OneUptime AI a proposés pour les incidents et les alertes que vous pouvez voir, les plus récents d'abord : chacun avec son runbook ou son plan de commandes, pourquoi l'IA l'a proposé, s'il a été exécuté et si le correctif a tenu. Par incident, alerte, statut ou vérification
- **`list_code_tasks`** : ce que des personnes et OneUptime ont demandé à l'IA de faire dans le code des dépôts que vous pouvez lire, le plus récent d'abord, comme le liste **Code** : l'état de chaque demande, sa dernière réponse, sa pull request et les lignes qu'elle a modifiées. Dans un seul dépôt, par état, titre ou numéro, ou les revues de production des pull requests
- **`get_ai_outcomes`** : ce qu'a donné le travail de OneUptime AI au cours des douze dernières semaines, comme le montre **IA** > **Résultats** : les appels d'astreinte qu'il a empêchés de réveiller des gens, les correctifs que la production a vérifiés, les causes racines que des personnes ont confirmées, ce qu'il a fait pour la Sécurité des données et les fuites détectées avant la fusion, semaine par semaine. Avec `part` et `outcome`, les enregistrements que compte l'un de ces nombres
- **`query_telemetry_resources`** / **`query_resource_telemetry`** : l'infrastructure que surveille le projet (hôtes, clusters, hôtes Docker et Podman, virtualisation et stockage, bases de données, équipements réseau, fonctions serverless, flottes IoT et ressources cloud) et quand chaque ressource a été vue pour la dernière fois, et les métriques, le volume de logs ou les opérations de l'une d'elles
- **`query_containers`** : les conteneurs d'un hôte Docker ou Podman : d'abord ceux qui ont cessé de remonter des données, puis ceux qui utilisent le plus de CPU ou de mémoire, ou qui redémarrent le plus
- **`search_security_events`** / **`security_event_summary`** : ce qui a été fait, par qui et sur quoi, et combien d'événements il y a eu de chaque classe et de chaque gravité. Ces deux outils nomment des adresses et des personnes, ce que la réponse de tous les autres outils omet

Un outil lit ce que la clé API ou la personne connectée peut lire dans le tableau de bord, et rien de plus. Sa réponse omet les secrets et, sauf pour les événements de sécurité, les données personnelles, et renvoie à la page du tableau de bord qui montre la même chose. Pour lister tous ces outils, connectez-vous avec `?toolsets=sre`.

L'outil **`confirm_or_dismiss_insight`** fait ce que font les boutons **Confirmer** et **Ignorer** d'une analyse : `verdict: "Confirmed"` dit que le constat méritait d'être signalé, et `verdict: "Dismissed"` dit qu'il ne le méritait pas et ferme l'analyse. Confirmer une analyse ignorée la rouvre. Vos réponses indiquent à OneUptime lesquels de ses constats sont utiles. L'outil modifie l'analyse, une connexion en lecture seule ne peut donc pas l'utiliser ; pour le lister, connectez-vous avec `?toolsets=closed-loop`.

L'outil **`start_code_task`** demande à l'IA de travailler dans un dépôt, comme le fait la zone de demande de **Code** : `message` dit ce qu'il faut examiner ou corriger, et un `incidentId`, `alertId` ou `aiInsightId` lui donne ce que vous êtes en train de regarder. Il est soumis aux mêmes conditions qu'une demande faite dans **Code** : le plan du projet, l'autorisation de modifier le dépôt, l'IA activée dans le projet, la connexion du dépôt, un fournisseur LLM, les limites du jour et un Runner en ligne. La tâche part de la branche principale du dépôt, ou de `baseBranch`, et ouvre une pull request quand elle modifie du code ; `list_code_tasks` montre où elle en est. L'outil lance un travail, une connexion en lecture seule ne peut donc pas l'utiliser ; pour le lister, connectez-vous avec `?toolsets=closed-loop`.

L'outil **`watch_pull_request_in_production`** demande à OneUptime de suivre une pull request qu'il n'a pas ouverte, celle d'une personne ou d'un autre agent, à travers sa fusion et son déploiement, jusqu'à un verdict de production : `pullRequestUrl`, ou `codeRepositoryId` et `pullRequestNumber`, la désigne, et `checkType` dit ce que la production doit montrer, comme une exception qui cesse ou un span qui devient plus rapide. L'outil **`get_pull_request_production_verdict`** lit où en est une pull request suivie : pas commencée, en attente de son déploiement, en observation, vérifiée, en régression ou invérifiable, avec ce qui a été déployé et quand. Surveiller une pull request change ce que OneUptime suit, une connexion en lecture seule ne peut donc que lire les verdicts.

L'outil **`trigger_runbook`** démarre une exécution d'un runbook, comme le fait **Exécuter** sur sa page : `runbookId` le désigne, un `incidentId`, `alertId` ou `scheduledMaintenanceId` relie l'exécution à ce qu'elle concerne, et `inputs` donne leurs valeurs à ses étapes. Il est soumis aux mêmes conditions qu'une exécution démarrée dans le tableau de bord : l'autorisation d'exécuter des runbooks, un droit dont les étiquettes couvrent le runbook, un incident, une alerte ou un événement de maintenance que vous pouvez lire et, si l'incident ou l'alerte est privé, en être propriétaire. L'outil lance un travail, une connexion en lecture seule ne peut donc pas l'utiliser ; pour le lister, connectez-vous avec `?toolsets=closed-loop` ou `?toolsets=workflows`.

L'outil **`trigger_workflow`** exécute un flux de travail, comme le fait **Exécuter le flux de travail** dans son Constructeur : `workflowId` le désigne, `data` donne à son déclencheur les données avec lesquelles s'exécuter, `isDryRun` l'exécute sans les étapes qui modifient quelque chose, et `failOnUnresolvedReferences` l'arrête sur une référence `{{...}}` qui ne se résout en rien. Un flux de travail dont le déclencheur agit sur un enregistrement prend cet enregistrement par son numéro, comme `INC-8`, ou par son ID. L'outil est soumis aux mêmes conditions que l'exécution d'un flux de travail dans le tableau de bord : l'autorisation d'exécuter des flux de travail, un droit dont les étiquettes couvrent le flux de travail, et les autorisations avec lesquelles le flux de travail s'exécute. Un flux de travail désactivé ne s'exécute que si une personne le démarre, comme exécution de test ; une clé API ne peut donc pas en démarrer un. L'outil lance un travail, une connexion en lecture seule ne peut donc pas l'utiliser ; pour le lister, connectez-vous avec `?toolsets=closed-loop` ou `?toolsets=workflows`.

## Outils pour mettre les choses en place

Le serveur a aussi les actions de mise en place de Demander à l'IA, un appel chacune : ce que vous mettez en place, plutôt qu'un enregistrement à la fois. Chacune crée les enregistrements que Demander à l'IA et les configurations guidées créent pour les mêmes réponses, avec les mêmes vérifications :

- **`set_up_website_monitoring`** : un moniteur de site web ou d'API pour une adresse, qui ouvre un incident quand l'adresse ne répond pas ou répond par une erreur. Il est à vous, et une adresse qu'un moniteur vérifie déjà n'en reçoit pas un second
- **`set_up_service_monitor`** : un des moniteurs que la configuration guidée de la télémétrie recommande pour un service qui envoie de la télémétrie : pour les requêtes en échec, les requêtes lentes, les exceptions non gérées ou une hausse des journaux d'erreurs. Il ouvre une alerte pour votre équipe, et un moniteur que le service a déjà n'en reçoit pas un second
- **`set_up_paging`** : dans un projet qui n'alerte encore personne, sa première politique d'astreinte, qui vous alerte, ainsi que les personnes et les équipes que vous nommez, pour chaque nouvel incident et chaque nouvelle alerte
- **`add_to_on_call_policy`** : des membres et des équipes ajoutés à une politique d'astreinte que le projet a déjà, à l'un de ses niveaux ou comme nouveau niveau qui les alerte quand personne n'acquitte. Une personne qu'un niveau alerte déjà n'est pas ajoutée deux fois. Une personne invitée qui n'a pas encore rejoint le projet est ajoutée par l'adresse à laquelle elle a été invitée, et alertée une fois qu'elle l'a rejoint. Une adresse sans invitation au projet n'est pas ajoutée
- **`invite_people`** : des personnes invitées au projet par e-mail. Chacune reçoit un e-mail d'invitation à votre nom, et une adresse déjà dans le projet n'est pas invitée de nouveau. Elles ne sont alertées qu'une fois qu'elles ont rejoint le projet, et `add_to_on_call_policy` peut les ajouter avant cela à une politique d'astreinte par leur adresse
- **`set_how_to_reach_me`** : comment les alertes vous joignent, par exemple un SMS tout de suite puis un appel après cinq minutes. Il remplace vos réglages de Comment me joindre et n'utilise que les moyens que vous avez vérifiés. Un numéro de SMS ou d'appel téléphonique qu'un administrateur a ajouté pour vous compte ici comme vérifié si votre serveur vous y joint avant que vous ne le vérifiiez
- **`publish_status_page`** : une page de statut publique qui montre les moniteurs que vous nommez
- **`add_monitors_to_status_page`** : des moniteurs ajoutés à une page de statut que le projet a déjà
- **`who_is_told`** : qui est prévenu quand un moniteur tombe en panne, et ce qui empêcherait de joindre quelqu'un. Il ne change rien

Ils agissent en votre nom, connecté avec OAuth : une clé d'API de projet ne peut pas utiliser les huit qui créent quelque chose. Votre client vous demande avant chacun d'eux, et sa réponse dit ce qui a été créé. Ce qui manque, comme une autorisation, une adresse ou de la place dans le forfait, est dit avant que quoi que ce soit soit créé.

## Outils pour la Sécurité des données

Le serveur dispose aussi des [actions de Sécurité des données de Demander à l'IA](/docs/data-security/integrations#demander-à-lia), un appel chacune. Chacune apporte exactement la modification que fait son bouton dans la Sécurité des données, en votre nom et avec vos autorisations, après les mêmes vérifications :

- **`query_data_security_proposals`** : ce que propose OneUptime AI en attendant une personne, les plus risquées d'abord. Avec `which: "data-types"`, les types de données qu'elle a trouvés et que les analyses ne recherchent pas encore : le nom, la catégorie et la sensibilité de chacun, la façon dont il a été prouvé, et les magasins et champs où il se trouve, jamais une valeur. Il ne change rien
- **`draft_data_security_rule`** : une règle de résidence, de propriétaire ou d'étiquettes rédigée à partir d'une phrase, comme « les données personnelles de l'UE doivent rester dans l'UE », avec les magasins qu'elle couvre aujourd'hui. Il ne change rien
- **`scrub_data_security_finding`** : **Nettoyer** une détection dans la télémétrie
- **`judge_data_security_finding`** : **Confirmer**, ou **Non sensible** avec une raison, et de même pour les détections semblables
- **`change_data_security_issue`** : **Rouvrir**, **Attribuer**, **Accepter le risque** ou **Pas un problème**
- **`set_data_store_owners`** : les propriétaires d'un magasin, ajoutés ou retirés
- **`save_data_security_rule`** : une règle que `draft_data_security_rule` a rédigée
- **`respond_on_data_store`** : une action de réponse via la connexion cloud du magasin, comme **Bloquer l'accès public**
- **`fix_data_security_issue_with_ai`** : **Corriger avec l'IA**, une pull request que quelqu'un relit et fusionne
- **`decide_data_security_proposal`** : **Approuver** ou **Ignorer** une proposition

Demander à l'IA demande à une personne avant certaines de ces actions dans tous les modes, sur une carte qui dit ce qui change, ce qui cesse de fonctionner et ce que cela coûte : répondre sur un magasin, **Non sensible**, **Accepter le risque**, **Pas un problème**, changer les propriétaires d'un magasin, enregistrer une règle, décider d'une proposition, un nettoyage que quelque chose lit, et **Confirmer** dans un projet qui alerte quelqu'un pour un problème critique. Ce serveur ne peut pas vous montrer cette carte, il les refuse donc, dit pourquoi, et nomme la page de OneUptime où vous faites la modification. Rien n'est jamais exécuté sans elle.

Les outils de création, de mise à jour et de suppression sont soumis à la même règle, pour un client connecté avec OAuth comme pour une clé API, quelles que soient ses autorisations : une écriture qui apporte l'une de ces modifications est refusée dans les mêmes termes, et la réponse nomme la même page. `update_data_security_issue` ne met `status` ni à `Accepted` ni à `Not an issue`, `update_data_store_finding` n'active pas `isSuppressed`, ni `isConfirmed` là où quelqu'un est alerté pour un problème critique, et `create_residency_rule` n'enregistre aucune règle. Ils ne font pas non plus ce que OneUptime AI ne fait qu'après avoir demandé à une personne, quoi que disent ses règles : un type de données désactivé dans `disabledDataTypeIds`, un emplacement exclu des analyses d'un magasin dans `scanExclusions`, ou une étape de playbook de sécurité qui confine une menace, ou répond sur un magasin de données, sans l'approbation de personne. Et `update_label` ne renomme pas une étiquette qui dit production, comme `Production` ou `env: prod`, en un nom qui ne le dit pas, et `delete_label` n'en supprime aucune : une telle étiquette tient les ressources cloud qui la portent à l'écart des plannings hors heures et des règles IA qui agissent sans demander, et le refus nomme **Paramètres du projet → Basique → Étiquettes**, où vous effectuez la modification.

Toute autre écriture se fait comme avant : un problème rouvert, attribué ou résolu, une détection de nouveau marquée comme sensible, une règle renommée ou désactivée, un type de données réactivé, toute autre étiquette renommée ou supprimée. `oneuptime_describe_resource` indique quelles écritures d'une ressource sont refusées, et l'agent reçoit la consigne de ne pas en réessayer une, ni de la faire d'une autre façon.

Les autres agissent en votre nom, connecté avec OAuth : une clé d'API de projet ne peut pas les utiliser, et n'utilise que les deux qui ne changent rien. Sur un serveur auto-hébergé, `MCP_READ_ONLY=true` ne laisse que les outils qui ne changent rien, et `MCP_ALLOW_DESTRUCTIVE=false` refuse de retirer les propriétaires d'un magasin, ce qui les supprime.

## Interroger la télémétrie

Les logs, les métriques, les traces (spans), les exceptions, les logs de moniteurs et les autres types de télémétrie sont accessibles par des outils `list_` et `count_` en lecture seule (`list_logs`, `list_metrics`, `list_spans`, `list_exception_instances`, `list_monitor_logs` et leurs jumeaux `count_`). La télémétrie arrive par OpenTelemetry, il n'y a donc pas d'outils de création.

Interrogez toujours la télémétrie avec une plage de temps. Un champ de requête prend une valeur, ou un objet d'opérateur :

```json
{
  "query": {
    "time": { "_type": "GreaterThan", "value": "2026-07-04T00:00:00.000Z" }
  },
  "sort": { "time": "DESC" },
  "limit": 50
}
```

Les opérateurs sont `EqualTo`, `NotEqual`, `IsNull`, `NotNull`, `EqualToOrNull`, `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual`, `InBetween`, `Search` et `Includes`. Les valeurs de tri sont `"ASC"` ou `"DESC"`.

Les outils `list_` et `count_` acceptent n'importe quel champ, ce qui garde la liste des outils assez petite pour qu'un client la charge d'un seul coup. Pour voir les champs d'une ressource, ce que chacun signifie et quels opérateurs il accepte, un agent appelle `oneuptime_describe_resource` avec la ressource ou l'un de ses outils, comme `Incident` ou `list_incidents`.

Les autres outils `list_`, des incidents, des moniteurs et de tout autre type d'enregistrement, trient comme le fait l'API : un champ prend une direction, ou `{ "direction": "DESC", "nulls": "LAST" }` pour placer en dernier les enregistrements sans valeur dans ce champ, et une relation vers un enregistrement trie selon un champ de l'enregistrement qu'elle nomme, comme dans `{ "incidentSeverity": { "order": "ASC" } }`. `oneuptime_describe_resource` marque chacune de ces relations avec `sort` et nomme les champs selon lesquels elle trie sous `sortBy`.

## Sélection des champs et pagination

Les outils `get_` et `list_` prennent un tableau `select` facultatif de noms de champs. Par défaut, tous les champs lisibles reviennent sauf les plus lourds (colonnes JSON, texte très long et HTML), qu'il faut demander dans `select`. Un état, un statut ou une sévérité revient avec son nom à côté de son ID : le `currentIncidentState` d'un incident sous la forme `{"_id": ..., "name": "Resolved", "isResolvedState": true}`, son `incidentSeverity` avec son `name`, l'état et la sévérité d'une alerte de la même façon, et le `currentMonitorStatus` d'un moniteur avec l'indication qu'il est opérationnel ou hors ligne. Un agent peut ainsi dire, avec `list_incidents` seul, quels incidents sont encore ouverts et quelle est la sévérité de chacun.

Les champs secrets, comme le `webhookSecretKey` d'un flux de travail ou l'`incomingRequestSecretKey` d'un moniteur, ne reviennent pas non plus. Un outil n'en renvoie un que si `select` le nomme, et seulement à un appelant qui a le droit de le lire. `oneuptime_describe_resource` les marque `secret`. Un client connecté en **Lecture seule** ne reçoit jamais une clé secrète que seules peuvent lire les personnes autorisées à modifier l'enregistrement, comme ces deux-là : quiconque en a une peut exécuter le flux de travail ou envoyer des données à la place du moniteur. Pour qu'un client puisse en lire une, connectez-le de nouveau et choisissez **Lecture et écriture**.

Les outils de liste paginent avec `limit` (10 par défaut, 100 au plus) et `skip`, et chaque réponse de liste dit exactement ce qu'elle a renvoyé :

```json
{
  "returnedCount": 10,
  "totalCount": 42,
  "skip": 0,
  "limit": 10,
  "hasMore": true,
  "data": ["..."]
}
```

## Exemples d'utilisation

### Questions courantes

```text
"What's the current status of all my monitors?"
"Show me incidents from the last 24 hours"
"List the teams in this project"
"Show me our on-call policies"
```

### Moniteurs et incidents

```text
"Create a new website monitor for https://example.com that checks every 5 minutes"
"Set up an API monitor for https://api.example.com/health with a 30-second timeout"
"Disable the monitor for staging.example.com while we're doing maintenance"
"Create a high-priority incident for the database outage affecting user authentication"
"Add a note to incident #123 saying 'Database connection restored, monitoring for stability'"
"Mark incident #456 as resolved"
```

### Pages de statut

```text
"Update our status page to show 'Investigating Payment Issues' for the payment service"
"Create a status page announcement about scheduled maintenance this weekend"
```

### Requêtes sur les pages de statut publiques (sans clé API)

Ces requêtes fonctionnent sans identifiants, avec les seuls outils des pages de statut publiques :

```text
"What's the current status of status.example.com?"
"Show me recent incidents from the OneUptime status page"
"Are there any maintenance events on status.acme.com?"
"Get the latest announcements from my public status page with ID abc123-..."
```

### Plusieurs étapes à la fois

```text
"Create a scheduled maintenance window for Saturday 2-4 AM, disable all monitors for api.example.com during that time, and update the status page"
"Show me all monitors that have been down in the last hour, create incidents for any that don't already have one"
```

## Autorisations des clés API

| Ce que fait l'agent | Choisir sous **Accès** |
| --- | --- |
| Lit seulement | **Lecteur**, ou ajoutez des autorisations de lecture sur la page de la clé |
| Crée, met à jour et supprime aussi | **Administrateur du projet**, ou ajoutez le rôle Administrateur du projet sur la page de la clé |

Donnez à chaque clé le minimum dont elle a besoin, renouvelez les clés régulièrement, gardez une clé distincte pour chaque environnement, et surveillez ce que fait chaque clé dans OneUptime.

## Configuration en auto-hébergement

La connexion fonctionne d'emblée sur une instance auto-hébergée. Deux paramètres la modifient :

| Variable d'environnement | Valeur Helm | Ce qu'elle fait |
| --- | --- | --- |
| `DISABLE_MCP_OAUTH` | `mcpOAuth.disabled` | Mettez `true` pour désactiver la connexion. Les points de terminaison OAuth ne sont plus servis et le serveur MCP n'accepte plus que les clés API. Rien n'est supprimé ; les clients connectés refonctionnent quand elle est réactivée. |
| `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS` | `mcpOAuth.disableClientIdMetadataDocuments` | Mettez `true` sur une instance qui ne peut pas joindre internet. Un client peut s'identifier avec une URL que OneUptime récupère ; avec ce paramètre, les clients s'enregistrent plutôt directement auprès de votre instance, ce qui ne demande aucune requête sortante. |

Si vous faites tourner votre propre proxy inverse devant OneUptime, transmettez `/.well-known/oauth-protected-resource` et `/.well-known/oauth-authorization-server` (et tout ce qui se trouve en dessous) à OneUptime en même temps que `/mcp`. L'ingress fourni le fait déjà.

Le serveur construit chaque URL OAuth à partir des paramètres `HOST` et `HTTP_PROTOCOL`, ils doivent donc correspondre à l'adresse que les gens utilisent pour joindre votre instance.

## Dépannage

### Problèmes de connexion

- **Le client ne me demande jamais de me connecter** : le client ne prend peut-être pas en charge l'autorisation MCP, ou il est configuré avec un en-tête de clé API, qui a la priorité. Retirez l'en-tête pour vous connecter à la place.
- **Mon projet est grisé sur la page d'autorisation** : la page indique pourquoi à côté du nom du projet : le plan du projet n'inclut pas la connexion de clients MCP, le projet exige le SSO et ce navigateur ne s'y est pas connecté avec le SSO, ou votre équipe est bloquée pour la connexion de clients.
- **Un outil est refusé comme "read-only"** : le client a été autorisé en lecture seule. Connectez-le de nouveau et choisissez **Lecture et écriture**.
- **Le client a cessé de fonctionner** : il a été déconnecté, n'a pas servi depuis 30 jours, vous avez été retiré du projet, ou la session SSO du projet a expiré ou son fournisseur a été désactivé. Connectez-le de nouveau.
- **Auto-hébergé - le client dit ne pas trouver le serveur d'autorisation** : vérifiez que `HOST` et `HTTP_PROTOCOL` correspondent à votre adresse publique, et que votre proxy transmet les chemins `/.well-known/oauth-*`.

### Erreurs d'autorisation

La clé API, ou pour un client connecté par connexion votre propre compte, a besoin des bonnes autorisations : un accès en lecture pour lister des enregistrements, un accès en écriture pour les créer et les mettre à jour, et un accès en suppression pour les retirer.

### Problèmes de liaison

Vérifiez que l'adresse de OneUptime est correcte et joignable, que la clé API est valide et que le point de terminaison de santé répond (voir [Points de terminaison disponibles](#points-de-terminaison-disponibles)).

### Clé API invalide

- Vérifiez la clé API dans vos paramètres OneUptime, sans espaces ni caractères en trop
- Vérifiez que la clé n'a pas expiré
- Sur OneUptime Cloud, un `402` qui indique que les clés API demandent le plan Growth signifie que le projet est en dessous : passez le projet à un plan supérieur dans **Paramètres du projet → Facturation et factures → Facturation**, et la même clé refonctionne

### Erreurs de session

Le serveur MCP est sans état : il n'émet ni ne suit d'identifiants de session, si bien que chaque requête fonctionne sur n'importe quel réplica. Un client qui envoie un en-tête `mcp-session-id` hérité d'une ancienne version du serveur peut l'omettre ; il est ignoré. Mettez à jour une ancienne configuration de client qui attend du serveur qu'il renvoie un identifiant de session.

## Ressources disponibles

| Domaine | Enregistrements avec des outils de création, de lecture, de liste, de mise à jour, de suppression et de comptage |
| --- | --- |
| Supervision | Monitor, Monitor Status, Monitor Status Event |
| Gestion des incidents | Incident, Incident State, Incident Severity, Incident State Timeline, Incident Public Note, Incident Internal Note, Incident Alert, Postmortem Action Item, Postmortem Comment, Postmortem Status, Postmortem Version |
| Alertes | Alert, Alert State, Alert Severity, Alert State Timeline, Alert Internal Note |
| Pages de statut | Status Page, Status Page Announcement |
| Maintenance planifiée | Maintenance Event, Scheduled Maintenance State, Scheduled Maintenance State Timeline |
| Équipes et astreinte | Team, On-Call Policy, On-Call Schedule |
| Étiquettes | Label |
| Services, SLO et hôtes | Service, Service Level Objective, Host |
| Flux de travail et runbooks | Workflow, Runbook |
| Sécurité | Security Case, Security Case Evidence, Security Case Note, Security Case Priority, Security Case Status, Security Case Task, Security Detection, Security Playbook |
| Sécurité des données | Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Data Security Setting, Check Setting, Compliance Setting, Custom Data Type, Residency Rule |
| Observabilité des données | Data Asset, Data Check, Data Observability Setting, Data Pipeline, Data Product, Data Reconciliation, BI Tool, BI Dashboard, Warehouse Job |
| Cloud | Cloud Budget, Cloud Cost Group, Cloud Cost Line Item, Cloud Cost Report, Cloud Cost View, Required Tag |

| Domaine | Télémétrie avec des outils de liste et de comptage seulement |
| --- | --- |
| Observabilité | Log, Metric, Span, Exception Instance, Monitor Log |
| Sécurité | Security Event, Threat Intel Indicator |
| Changements et coûts | Change Event, Kubernetes Cost Allocation |

Les outils sont nommés en snake case : `create_incident`, `get_incident`, `list_incidents`, `update_incident`, `delete_incident` et `count_incidents`, ou `list_logs` et `count_spans` pour la télémétrie. `create_incident` et `create_alert` prennent aussi `ownerUsers` et `ownerTeams` : les identifiants des utilisateurs et des équipes à qui l'enregistrement appartient dès le départ, et qui sont prévenus de sa création.

## Étapes suivantes

:::cards
- [Demander à l'IA](/docs/ai/ask-ai): Interrogez plutôt votre projet depuis OneUptime.
- [Référence de l'API OneUptime](/docs/api-reference/api-reference): L'API REST derrière chaque outil.
- [Autorisations](/docs/permissions/index): Ce qu'un rôle, une équipe ou une clé API peut faire.
:::
