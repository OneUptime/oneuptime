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

## Tools not available yet

This server does not offer the following tools of OneUptime's MCP server yet. They are not listed, and a client that calls one by name is told that nothing was done and which issue tracks what the tool waits on.

- **Setting things up**: `apply_setup_health_fix`, `set_up_paging`, `add_to_on_call_policy`, `invite_people`, `set_how_to_reach_me`, `add_monitors_to_status_page`, `who_is_told`, whose Ask AI setup actions are not ported yet ([issue 15674](https://github.com/OneUptime/oneuptime/issues/15674))
- **Data Security**: `query_data_security_proposals`, `draft_data_security_rule`, `scrub_data_security_finding`, `judge_data_security_finding`, `change_data_security_issue`, `set_data_store_owners`, `save_data_security_rule`, `respond_on_data_store`, `fix_data_security_issue_with_ai`, `decide_data_security_proposal`, whose Ask AI Data Security actions are not ported yet ([issue 14516](https://github.com/OneUptime/oneuptime/issues/14516))

Every other tool this page names works.

## Outils de réponse aux incidents

En plus des outils pour chaque type d'enregistrement, le serveur a des outils conçus pour répondre aux incidents et aux alertes :

- **`acknowledge_incident`** / **`resolve_incident`** : faire passer un incident à l'état Acknowledged ou Resolved du projet, comme le fait le bouton du tableau de bord
- **`acknowledge_alert`** / **`resolve_alert`** : la même chose pour les alertes
- **`add_incident_note`** : ajouter une note à un incident avec `visibility: "internal"` (seules les personnes qui peuvent voir l'incident, par défaut) ou `visibility: "public"` (publiée sur la page de statut). Le Markdown est pris en charge
- **`add_alert_note`** : ajouter une note interne à une alerte

Une boucle typique : `list_incidents` → `acknowledge_incident` → enquêter avec `list_logs` → `add_incident_note` (publique) → `resolve_incident`.

L'outil **`oneuptime_whoami`** renvoie le projet auquel appartiennent vos identifiants (son ID et son nom). Pour un client connecté par connexion, il indique aussi sous quel compte il est connecté et s'il peut faire des modifications. C'est un bon premier appel pour qu'un agent se repère, et comme les outils de création prennent `projectId` dans les identifiants, l'agent n'a jamais à passer d'ID de projet.

L'outil **`get_setup_health`** vérifie ce qui est mal configuré ou manquant dans le projet (moniteurs sans politique d'astreinte, méthodes de notification non vérifiées, sondes déconnectées, pages de statut sans moniteurs) et renvoie la correction recommandée pour chaque constat. Il ne modifie rien. It answers a client that signed in, as the Setup health page answers a member of the project, and refuses an API key.

L’outil **`oneuptime_call_read_tool`** exécute tout outil de projet en lecture seule découvert via `oneuptime_list_resources` — comme `list_security_events`, `get_runbook` ou `get_data_table_lineage` — même lorsqu’il ne figure pas directement dans l’ensemble par défaut `core`. Passez `tool` et un objet optionnel `arguments`. Il ne modifie rien et refuse les outils d’écriture ; connectez-vous avec `?toolsets=all` ou un ensemble de domaine pour appeler des outils d’écriture hors de `core`.

L'outil **`get_data_table_freshness`** indique à un agent si une table que Data Observability surveille est à jour avant qu'il n'utilise ses données : à jour ou en retard selon le rythme propre de la table, quand elle a changé pour la dernière fois, ses alertes ouvertes, et comment s'est passée la dernière exécution de chaque pipeline qui l'écrit. Passez `table` sous la forme `schema.table`, du seul nom de la table ou de son ID. Il ne modifie rien.

L'outil **`get_data_table_lineage`** indique à un agent à partir de quoi une table surveillée est construite et ce qui est construit à partir d'elle, avant qu'il ne modifie la table ou ne se fie à ses données : les tables en amont et en aval qui sont en retard, supprimées, qui ont des alertes ouvertes ou dont le pipeline a échoué à sa dernière exécution, les plus proches d'abord, chacune avec le nombre d'étapes qui l'en séparent, puis les autres, les pipelines qui chargent ses sources depuis l'extérieur et les tableaux de bord BI construits dessus. Il va jusqu'à trois étapes de chaque côté, ou jusqu'à cinq avec `depth`. Passez `table` comme pour `get_data_table_freshness`. Il ne modifie rien.

L'outil **`oneuptime_move_in_list`** déplace une ligne d'une liste ordonnée, comme une sévérité d'incident, un état d'incident ou un statut de moniteur, à la place d'une autre ligne, comme le fait un glisser-déposer dans le tableau de bord : les lignes intermédiaires se décalent d'une place, et il répond avec chaque ligne dont le numéro a changé. Passez `resource` (comme `Incident Severity`), l'`id` de la ligne et `placeOfId`, l'ID de la ligne dont elle prend la place. Écrire le numéro d'une ligne avec son outil `update_` ne place que cette ligne, à côté de toute ligne qui a déjà ce numéro.

## Tools for investigating

These tools find out what happened in your project, from its telemetry, its infrastructure, its incidents and alerts, its monitors and SLOs, and the people who were paged. They change nothing, so a read-only connection can use them too:

- **`lookup_context`**: the project's services, its metric names and the attributes its telemetry carries, so the other tools are called with exact names
- **`search_logs`** / **`log_histogram`**: the log lines that match, and how many there are of each severity over time
- **`get_trace`** / **`query_traces`**: one trace's spans as a tree, and how long operations take and how often they fail
- **`query_metrics`**: a metric over time, as one number or as one series for each value of an attribute
- **`baseline_anomaly`**: whether a metric is normal for this hour of the week, judged by its earlier weeks
- **`top_exceptions`**: the open exceptions seen most, when each was first and last seen, and where in the code it happened
- **`get_profile_hotspots`** / **`compare_profiles`** / **`get_profile_function`**: where a profiled service spends its CPU time or memory, what took more of it after a change, and one function's part of it
- **`recent_changes`**: deploys, changes in connected cloud accounts, new exceptions, monitors that went down or up, and maintenance, in one list, the newest first
- **`get_change_details`**: one change from `recent_changes`, by its `changeId`: its service, version, commit and environment, and for a deploy whose commit is in a repository connected to OneUptime on GitHub, GitLab, Forgejo or Gitea that you can read, the commits it shipped since the service's previous deploy, with their pull or merge requests and the files they touched
- **`query_feature_flag_impact`**: whether a variant of a feature flag your telemetry names (OpenTelemetry `feature_flag.*`) did worse than the flag's baseline: its span error rate, p99 latency, exceptions per span and RUM sessions with an error, the regressions first
- **`find_code_for_exception`**: for an exception from `top_exceptions`, the repository connected to OneUptime its code is in and the files and lines its stack trace names, each with whether `read_code_file` opens it
- **`search_code`** / **`read_code_file`**: the file paths of a repository connected to OneUptime that match a part of their name, and a file's lines, numbered, on its main branch, another branch or a commit, with values that look like secrets or personal data hidden
- **`query_incidents`** / **`query_alerts`**: the open ones, or the latest, with their state, severity and owners; or one of them in full, by its ID
- **`search_incidents`** / **`search_alerts`**: past ones that say what happened, in any words, the closest first
- **`get_incident_timeline`** / **`get_alert_timeline`**: what was done about one of them, when and by whom: its state changes, notes and feed
- **`get_ai_investigation`**: what OneUptime AI's investigation of one of them found: the root cause analysis it posted to the timeline, how its latest runs went, or why none has run yet
- **`query_monitors`**: the monitors with their status, what is broken first, or one of them with its owners and when its status last changed
- **`query_slos`**: the SLOs with how they did at their last evaluation, or one of them with its rules and its error budget policy
- **`query_on_call_policies`** / **`get_on_call_status`** / **`query_on_call_pages`**: whom each on-call policy pages, who is on call now, and the pages that were sent and who acknowledged them. Who was notified is each person's own to read, so signed in you see whether you were, and an API key is refused `query_on_call_pages`
- **`query_runbooks`**: the runbooks, or one of them with what each step does and how its latest runs went
- **`query_rum_applications`** / **`query_rum_web_vitals`**: the applications people use and whether data comes from each, and how quickly the pages of one show, against the time before
- **`query_ai_insights`**: the early warnings OneUptime AI found in the telemetry (new or spiking exceptions, error-log spikes, slower traces, drifting metrics), the latest first, with how each was triaged; or one of them with its evidence
- **`list_ai_insights`**: the same insights as the closed-loop toolset lists them: by severity, type and verdict too, with the AI runs that triaged and fixed each and a link to each, or one of them with its evidence
- **`list_auto_remediation_suggestions`**: the fixes OneUptime AI proposed for the incidents and alerts you can see, the latest first: each with its runbook or command plan, why AI proposed it, whether it ran and whether the fix held. By incident, alert, status or verification
- **`list_code_tasks`**: what people and OneUptime asked AI to do in the code of the repositories you can read, the latest first, as **Code** lists it: each request's state, its latest reply, its pull request and the lines it changed. In one repository, by state, title or number, or the pull requests' production reviews
- **`get_ai_outcomes`**: what OneUptime AI's work came to over the last twelve weeks, as **AI** > **Results** shows it: the pages it kept from waking people, the fixes production verified, the root causes people confirmed, what it did for Data Security and the leaks caught before they merged, week by week. With `part` and `outcome`, the records one of those numbers counts
- **`query_telemetry_resources`** / **`query_resource_telemetry`**: the infrastructure the project watches (hosts, clusters, Docker and Podman hosts, virtualization and storage, databases, network devices, serverless functions, IoT fleets and cloud resources) and when each was last seen, and one resource's metrics, log volume or operations
- **`query_containers`**: the containers of a Docker or Podman host: those that stopped reporting first, then the ones that use the most CPU or memory, or restart most
- **`search_security_events`** / **`security_event_summary`**: what was done, by whom and to what, and how many events there were of each class and severity. These two name addresses and people, which every other tool's answer leaves out

A tool reads what the API key or the person signed in may read in the dashboard, and nothing more. Its answer leaves out secrets, and personal data but for the security events', and links to the dashboard page that shows the same. To list them all, connect with `?toolsets=sre`.

The **`confirm_or_dismiss_insight`** tool does what the **Confirm** and **Dismiss** buttons of an insight do: `verdict: "Confirmed"` says the finding was worth raising, and `verdict: "Dismissed"` says it was not and closes the insight. Confirming a dismissed insight opens it again. Your answers tell OneUptime which of its findings help. It changes the insight, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`start_code_task`** tool asks AI to work in a repository, as the request box in **Code** does: `message` says what to investigate or fix, and an `incidentId`, `alertId` or `aiInsightId` gives it what you are looking at. It is held to what asking in **Code** is held to: the project's plan, permission to edit the repository, AI switched on in the project, the repository's connection, an LLM provider, the day's limits and a Runner online. The task starts from the repository's main branch, or from `baseBranch`, and opens a pull request when it changes code; `list_code_tasks` shows how it goes. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`watch_pull_request_in_production`** tool asks OneUptime to follow a pull request it did not open, a person's or another agent's, through its merge and deploy to a production verdict: `pullRequestUrl`, or `codeRepositoryId` and `pullRequestNumber`, names it, and `checkType` says what production must show, such as an exception that stops or a span that gets faster. The **`get_pull_request_production_verdict`** tool reads where a followed pull request stands: not started, waiting for its deploy, watching, verified, regressed or unverifiable, with what was deployed and when. Watching a pull request changes what OneUptime follows, so a read-only connection can only read verdicts.

The **`trigger_runbook`** tool starts a run of a runbook, as **Run** on its page does: `runbookId` names it, an `incidentId`, `alertId` or `scheduledMaintenanceId` links the run to what it is about, and `inputs` gives its steps their values. It is held to what starting a run in the dashboard is held to: permission to run runbooks, a grant whose labels reach the runbook, an incident, alert or maintenance event you can read, and for a private incident or alert, its owners. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

The **`trigger_workflow`** tool runs a workflow, as **Run Workflow** in its Builder does: `workflowId` names it, `data` gives its trigger what to run with, `isDryRun` runs it without the steps that change things, and `failOnUnresolvedReferences` stops it on a `{{...}}` reference that resolves to nothing. A workflow whose trigger acts on a record takes the record by its number, such as `INC-8`, or by its ID. It is held to what running a workflow in the dashboard is held to: permission to run workflows, a grant whose labels reach the workflow, and the permissions the workflow runs with. A workflow that is off runs only when a person starts it, as a test run, so an API key cannot start one. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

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
- **`decide_data_security_proposal`** : **Approuver** ou **Masquer** une proposition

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
