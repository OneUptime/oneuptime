# Accès au réseau privé

OneUptime refuse d'envoyer certaines requêtes sortantes vers des hôtes qui se résolvent dans une plage privée, de loopback ou link-local. Si vous avez essayé de faire pointer un flux de travail vers un outil interne, vous avez vu ce message :

> Webhook URL resolves to a private, loopback, or link-local address and is not allowed

Ce comportement par défaut est le bon pour le produit hébergé, où n'importe qui peut s'inscrire et où la cible d'un webhook est une saisie non fiable. Sur une instance auto-hébergée, il gêne une chose ordinaire : envoyer une alerte à un Mattermost, un Jira ou un système de tickets auto-hébergé qui n'existe que sur votre propre réseau.

Cette page explique comment l'autoriser, délibérément et de façon restreinte. Trois interrupteurs en décident, chacun pour son type de connexion, et ils se configurent sur des machines différentes :

| Ce que vous voulez joindre en interne | Où se trouve le réglage | Par défaut sur une installation auto-hébergée |
| --- | --- | --- |
| Flux de travail, webhooks de projet, webhooks utilisateur d'astreinte | L'environnement du **serveur d'API** | Adresses privées refusées |
| Sources de données, fournisseurs de LLM, serveurs SMTP, découverte OIDC et autres connexions | L'environnement du **serveur d'API** | Adresses privées autorisées |
| **Moniteurs** API, Website, Page de statut externe et Code JavaScript personnalisé | L'environnement propre de la **sonde** | Adresses privées refusées |

```mermaid title="Trois interrupteurs, chacun pour son type de connexion"
flowchart LR
    subgraph Server["Le serveur OneUptime"]
        direction TB
        Webhooks["Flux de travail<br/>et webhooks"]
        Outbound["Sources de<br/>données,<br/>fournisseurs<br/>de LLM,<br/>SMTP et autres<br/>connexions"]
    end
    subgraph Probe["Chaque sonde"]
        Monitors["Moniteurs<br/>API, Website,<br/>External<br/>Status Page et<br/>Custom<br/>JavaScript Code"]
    end
    Private["Votre réseau privé"]
    Webhooks -->|"désactivé<br/>par défaut"| Private
    Outbound -->|"activé<br/>par défaut"| Private
    Monitors -->|"désactivé<br/>par défaut"| Private
```

Les types de moniteurs natifs du réseau, comme Ping, Port, Certificat SSL, DNS, DNSSEC, SNMP / Équipement réseau, Requête SQL, Santé de base de données, Synthetic et Network Path, utilisent leurs propres transports. Le réglage de cette page régit les transports HTTP qui renvoient un contenu de réponse arbitraire à un projet : les moniteurs API, Website, Page de statut externe et Code JavaScript personnalisé.

:::cards
- [Webhooks et flux de travail](#webhooks-et-flux-de-travail): Autoriser un webhook à publier dans votre réseau.
- [Autres connexions sortantes](#autres-connexions-sortantes): Sources de données, fournisseurs de LLM et serveurs de messagerie.
- [Sondes et moniteurs](#sondes-et-moniteurs): Laisser une sonde vérifier des sites privés.
- [Vérifier que cela fonctionne](#vérifier-que-cela-fonctionne): Lire quel interrupteur nomme un refus.
:::

## Ce qui est bloqué, et ce qui peut être débloqué

Les cibles bloquées se répartissent en deux niveaux.

| Niveau | Plages | Peut-on l'autoriser ? |
| --- | --- | --- |
| **Privé** | RFC-1918 (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`), CGNAT (`100.64.0.0/10`), IPv6 unique-local (`fc00::/7`) et site-local (`fec0::/10`) | Oui |
| **Interdit** | Loopback (`127.0.0.0/8`, `::1`), l'adresse non spécifiée, link-local (`169.254.0.0/16`, `fe80::/10`), multicast, réservé, broadcast, et les noms `localhost` et `metadata.google.internal` | Seulement en nommant l'hôte ou le CIDR exact dans la liste d'autorisation des webhooks. Jamais pour les moniteurs. |

Le point de terminaison des métadonnées cloud `169.254.169.254` se trouve dans le niveau interdit pour une raison. Sur une VM cloud, il distribue les identifiants IAM de l'instance à tout ce qui peut faire une requête HTTP depuis la machine ; aucun réglage global ne l'ouvrira donc jamais.

Les écritures IPv6 qui portent une cible IPv4 – IPv4-mapped (`::ffff:10.0.0.5`), IPv4-compatible (`::10.0.0.5`), NAT64, 6to4, Teredo – sont classées selon l'adresse IPv4 qu'elles atteignent, quelle que soit leur écriture ; elles ne peuvent donc pas servir à faire passer une adresse interdite derrière une autorisation du niveau privé.

## Webhooks et flux de travail

Ces destinations sont couvertes, car la cible est une URL écrite par un membre authentifié de votre projet :

- Les composants **API** des flux de travail (GET / POST / PUT / PATCH / DELETE)
- Le composant **Mattermost** des flux de travail
- Les requêtes HTTP faites par le composant de flux de travail **Custom JavaScript**
- Les notifications par webhook de projet (incidents, alertes, moniteurs, astreinte, maintenance planifiée, événements de page de statut)
- Les **webhooks utilisateur** d'astreinte
- Les abonnés webhook des pages de statut que votre équipe ajoute, depuis le tableau de bord, avec une clé d'API ou par un flux de travail

**Non** couverts, et ils ne le seront jamais : les **abonnés webhook qui s'inscrivent sur une page de statut**. N'importe quel visiteur d'une page de statut publique peut en inscrire un ; assouplir cette destination permettrait à n'importe qui sur Internet de faire envoyer par votre serveur des POST dans votre réseau privé. Leurs webhooks n'atteignent que des adresses publiques, même après qu'un membre de votre équipe en a modifié un. Ce n'est pas configurable.

Les connexions sortantes qui ne sont pas des webhooks – sources de données externes, fournisseurs de LLM, serveurs SMTP (les paramètres SMTP d'un projet et le composant de flux de travail **Email**), points de terminaison de jetons OAuth SMTP, découverte OIDC et étapes HTTP des runbooks – sont régies séparément, par `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, et autorisent déjà les plages privées sur les installations auto-hébergées. Voir [Autres connexions sortantes](#autres-connexions-sortantes).

### Configurer le serveur d'API

Définissez l'une de ces variables, ou les deux, sur le serveur d'API puis redémarrez-le. Elles sont désactivées par défaut : une instance qui ne définit ni l'une ni l'autre se comporte exactement comme avant.

| Variable | Valeur Helm | Ce qu'elle autorise |
| --- | --- | --- |
| `ALLOW_PRIVATE_NETWORK_WEBHOOKS` | `webhooks.allowPrivateNetwork` | Tout le niveau privé, lorsqu'elle vaut `true`. |
| `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` | `webhooks.privateNetworkAllowlist` | Les hôtes et CIDR qu'elle nomme, quel que soit leur niveau. |

:::tabs
@tab Docker Compose
```bash title="config.env"
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
PRIVATE_NETWORK_WEBHOOK_ALLOWLIST=mattermost.internal,*.svc.cluster.local,10.20.0.0/16
```
@tab Kubernetes
```yaml title="values.yaml"
webhooks:
  allowPrivateNetwork: true
  privateNetworkAllowlist: "mattermost.internal,10.20.0.0/16"
```
:::

Sous Docker Compose, `config.env` contient une ligne `ALLOW_PRIVATE_NETWORK_WEBHOOKS=false` : modifiez-la plutôt que d'en ajouter une seconde, puis exécutez `npm run start`. Sous Kubernetes, mettez à niveau la release.

Les entrées de la liste d'autorisation peuvent être séparées par des virgules, des espaces ou des retours à la ligne, et chacune peut être :

- un nom d'hôte – `mattermost.internal`
- un joker – `*.svc.cluster.local` (correspond aux sous-domaines, pas au suffixe seul)
- une adresse IPv4 ou IPv6 – `10.20.30.40`, `fd00::1`
- un CIDR – `10.20.0.0/16`, `fd12:3456::/32`

Le schéma, le port, le chemin ou les informations utilisateur d'une entrée sont retirés ; coller l'URL de webhook que vous avez déjà fonctionne donc.

Un nom d'hôte nommé dans la liste d'autorisation est approuvé **sans vérification DNS** – c'est tout l'intérêt de le nommer, puisqu'on s'attend à ce qu'il se résolve vers une adresse que la liste de blocage refuserait. Une entrée d'adresse est comparée au littéral de l'URL et à chaque adresse que le DNS renvoie pour elle.

> [!CAUTION]
> **Ne mettez jamais `169.254.169.254`, ni aucune plage qui la contient, dans la liste d'autorisation.** Sur une VM cloud, cela donne à chaque membre de projet les identifiants IAM de votre instance.

## Autres connexions sortantes

Une seconde protection couvre les connexions sortantes dont un membre de projet choisit la cible mais qui ne sont pas des webhooks :

- les sources de données externes (connexions PostgreSQL, MySQL, SQL Server, ClickHouse, Elasticsearch et API REST), les connexions d'événements de sécurité comme Splunk, et les flux de threat intel
- les fournisseurs de LLM, y compris un Ollama ou un vLLM auto-hébergé
- les serveurs SMTP – les paramètres SMTP d'un projet et le composant de flux de travail **Email** – ainsi que les URL de jetons OAuth SMTP et de flux de travail
- la découverte OIDC pour l'authentification unique
- la vérification des domaines personnalisés des pages de statut et des tableaux de bord
- les étapes HTTP des runbooks
- l'URL de l'API Grafana OnCall depuis laquelle lit une importation (**Paramètres du projet** > **Avancé** > **Importer depuis un autre outil**)

Cette protection fonctionne à l'inverse des réglages de webhooks. Sur une installation auto-hébergée, elle **autorise** le niveau privé par défaut, car la base de données, le serveur de messagerie ou le serveur de modèles auxquels se connectent ces connexions se trouvent généralement sur votre propre réseau. Le niveau interdit – loopback, link-local et le point de terminaison des métadonnées cloud – est refusé dans tous les cas, et il n'existe pas de liste d'autorisation pour lui.

`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` la durcit. Donnez-lui la valeur `true` pour refuser aussi le niveau privé à ces connexions, par exemple quand les projets de votre instance appartiennent à des personnes qui ne devraient pas atteindre votre réseau interne :

:::tabs
@tab Docker Compose
```bash title="config.env"
DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true
```
@tab Kubernetes
```yaml title="values.yaml"
outboundConnections:
  blockPrivateNetwork: true
```
:::

Ce réglage ne s'applique pas à un fournisseur de LLM global, qu'un administrateur configure plutôt qu'un projet (avec les variables `GLOBAL_LLM_PROVIDER_*`, la valeur `vllm.globalProvider` du chart Helm, ou dans le Tableau de bord admin sous **Paramètres** > **Fournisseurs LLM globaux**) : un tel fournisseur peut toujours joindre des adresses privées, même si loopback et link-local lui restent refusés à lui aussi.

`true` l'active, quelle que soit la casse ; toute autre valeur le laisse désactivé, et OneUptime journalise un avertissement qui la nomme. Sur une instance avec `BILLING_ENABLED=true`, il est toujours activé, quoi que vous définissiez. Il ne change pas les cibles qu'autorisent les réglages de webhooks ci-dessus ou le réglage des sondes ci-dessous ; chaque barrière se configure séparément. Il change en revanche la formulation des refus, y compris pour les webhooks et les requêtes de flux de travail : s'il est activé, un nom d'hôte refusé est signalé sans dire vers quoi il s'est résolu (voir [Vérifier que cela fonctionne](#vérifier-que-cela-fonctionne)).

Sous Docker Compose, `config.env` contient une ligne `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=false` (ajoutez-la si votre `config.env` est plus ancien). Passez cette ligne à `true` plutôt que d'en ajouter une seconde, puis exécutez `npm run start` pour que les conteneurs soient recréés avec la nouvelle valeur ; `docker compose restart` ne relit pas `config.env`. Sous Kubernetes, définissez-le dans votre fichier de valeurs et mettez à niveau la release ; le chart le transmet aux pods de l'application et du worker.

S'il est activé, un nom d'hôte refusé est signalé sans dire vers quoi il s'est résolu, par exemple _"LLM provider host ollama.internal could not be reached."_ Un nom qui ne se résout pas du tout reçoit le même message, pour que les membres du projet ne puissent pas utiliser ces champs pour découvrir quels noms internes existent. Une adresse saisie sous forme d'IP est toujours nommée avec la raison, par exemple _"LLM provider host 10.0.4.12 is not allowed: private network address."_ Avec `LOG_LEVEL=DEBUG`, l'application journalise l'adresse vers laquelle chaque nom refusé s'est résolu.

Derrière un proxy sortant, les connexions faites en HTTP passent par lui, comme les webhooks : les sources de données et les connexions d'événements de sécurité lues en HTTP, les flux de threat intel, les fournisseurs de LLM, les URL de jetons OAuth, l'authentification unique OIDC, les calendriers externes, les serveurs MCP, les sauvegardes, la vérification des domaines personnalisés, les étapes HTTP des runbooks et l'importation Grafana OnCall utilisent le proxy défini dans `HTTPS_PROXY`, `HTTP_PROXY` ou `ALL_PROXY`, qu'il soit désigné par une adresse ou par un nom d'hôte. Un nom d'utilisateur ou un mot de passe contenant un caractère qu'une URL réserve, comme `@`, `:` ou `%`, s'écrit encodé en pourcentage, comme dans `http://user:p%40ss@proxy.internal:3128` pour le mot de passe `p@ss`, et OneUptime se connecte avec la valeur décodée. OneUptime vérifie toujours l'adresse d'abord et ne suit jamais de redirection, mais c'est le proxy qui résout le nom et établit la connexion : refusez donc les destinations link-local sur le proxy lui-même, `169.254.169.254` avant tout. Les requêtes du serveur lui-même vers les services avec lesquels il travaille passent aussi par le proxy : les e-mails via Amazon SES, Mailgun, Postmark, Resend, SendGrid et Microsoft Graph, les SMS et les appels via Twilio, les notifications push vers l'application mobile et vers les navigateurs, la connexion avec Google et avec Microsoft, les réunions Zoom, Google Meet et Microsoft Teams, Google SecOps, les places de marché cloud et AWS STS pour le rôle AWS du serveur lui-même. Le bot Microsoft Teams passe aussi par le proxy : quand il récupère les clés avec lesquelles il vérifie chaque message de Teams, quand il obtient ses jetons auprès de Microsoft et quand il répond. Quand le proxy refuse une requête, l'erreur le dit, avec ce que le proxy a répondu (`407` quand il n'a pas accepté le nom d'utilisateur et le mot de passe), et ne nomme jamais le proxy. Un hôte de `NO_PROXY` est contacté directement, à l'adresse que OneUptime a vérifiée quand il en vérifie une : listez-y vos hôtes internes, par nom, par un suffixe comme `.corp.example` ou par une plage d'adresses comme `10.0.0.0/8`. Le client de Twilio lui-même ne lisait que `HTTP_PROXY` : quand c'est le seul proxy défini, les SMS et les appels passent toujours par lui, et le serveur consigne une fois que ses autres requêtes HTTPS partent directement. Le service de métadonnées d'instance d'EC2 et les agents d'ECS et d'EKS Pod Identity, qui donnent au serveur ses propres identifiants AWS, ne répondent qu'à cette machine : ils sont donc toujours interrogés directement. Les connexions aux bases de données et SMTP et les serveurs Git se connectent toujours directement, sans proxy.

## Behind an outbound proxy

Set the proxy in one place:

:::tabs
@tab Docker Compose
```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```
@tab Kubernetes
```yaml title="values.yaml"
outboundProxy:
  httpsProxy: http://proxy.corp.example:3128
  httpProxy: http://proxy.corp.example:3128
  noProxy: .corp.example,10.0.0.0/8
```
:::

On Docker Compose, the app and the global Runner take them, and so do the worker, the critical worker and the telemetry writer of the scale overlay. The probe takes `GLOBAL_PROBE_1_HTTPS_PROXY_URL` and the settings beside it, and the Docker daemon a proxy of its own: see [Behind an outbound proxy](/docs/installation/docker-compose#behind-an-outbound-proxy). Run `npm start` after you change them. On Kubernetes, the chart sets them on every pod that runs OneUptime's code, the global Runner and the probes included: see [Behind an outbound proxy](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#behind-an-outbound-proxy) in the chart's reference.

OneUptime's own services are always reached directly, whatever `NO_PROXY` says, so you do not list them there. They are the hosts that `SERVER_APP_HOSTNAME`, `SERVER_HOME_HOSTNAME`, `DATABASE_HOST`, `CLICKHOUSE_HOST`, `VALKEY_HOST` and `TELEMETRY_WRITER_URL` name, and every Kubernetes Service: a name that ends in `.svc`, or in `.svc.cluster.local` (`.svc.` and your cluster's domain, when it has another). This machine (`localhost`, `127.0.0.1` and `::1`) is reached directly too, unless the proxy runs on it. List your other internal hosts in `NO_PROXY`, such as an API that a webhook or a Runbook HTTP step calls.

To see what the server uses, open the Support Bundle in the Admin Dashboard. Its `outboundProxy` names the proxy by host and port, never its user name or password, and lists the hosts reached directly whatever `NO_PROXY` says.

To see what gets through, open **Network & domains** under **OneUptime Health** in the Admin Dashboard and choose **Run again**. Its **Outbound** card connects to each service your settings use, the way OneUptime's own requests do, and says for each whether it went directly or through the proxy, and what stopped it: a name that does not resolve, a firewall that refuses or drops the connection, the proxy refusing the tunnel (`407` when it did not take the user name and password), or a certificate signed by an authority the server does not trust.

## Trust your own certificate authority

OneUptime refuses a server whose certificate your own certificate authority signed until it trusts that authority: an internal webhook, an SMTP relay, an SSO provider, a site a probe monitors, or a proxy that inspects TLS. Give it the authority's certificate, in PEM form, with one setting:

:::tabs
@tab Docker Compose
```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```
@tab Kubernetes
```yaml title="values.yaml"
ssl:
  trustedCaBundle:
    existingConfigMap: corp-ca
    key: ca.crt
```
:::

On Docker Compose, the file is on the server, and Docker Compose mounts it in every container that runs OneUptime's code: see [Trust your own certificate authority](/docs/installation/docker-compose#trust-your-own-certificate-authority). Run `npm start` after you set it. On Kubernetes, the chart mounts the ConfigMap, or the Secret that `existingSecret` names, in every pod that runs OneUptime's code, the global Runner and the probes included. `pem` takes the certificates themselves instead: see [Trust your own certificate authority](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#trust-your-own-certificate-authority) in the chart's reference. Either way, OneUptime trusts your certificate authorities besides the public ones, and so do the browsers of synthetic monitors.

`NODE_EXTRA_CA_CERTS` in `config.env` reaches no container. Turning certificate checks off, with `NODE_TLS_REJECT_UNAUTHORIZED=0` or the chart's `ssl.skipVerification`, lets anyone on the network read and change what OneUptime sends. **OneUptime Health** in the Admin Dashboard flags it, and names the setting above for your installation.

## Sondes et moniteurs

Quatre types de moniteurs sont concernés : **API**, **Site web**, **Page de statut externe** et **Code JavaScript personnalisé**. Sur une sonde standard, ils peuvent joindre des cibles HTTP(S) publiques, mais refusent l'espace d'adresses privé. Les moniteurs API, Website et Page de statut externe valident et figent les résultats DNS pour chaque connexion et revalident chaque redirection ; Code JavaScript personnalisé applique la même politique d'adresses dans le pont de son bac à sable.

L'interrupteur est lu par le **processus de la sonde dans son propre environnement**, pas dans celui du serveur d'API, et chaque sonde le lit : celles fournies avec Docker Compose, celles que déploie le chart Helm, et toute [sonde personnalisée](/docs/probe/custom-probe) que vous exécutez vous-même. Celui qui déploie une sonde contrôle son environnement, et c'est lui qui sait quel réseau cette sonde peut voir – une sonde personnalisée est généralement une autre machine, souvent gérée par une autre personne, et elle ne lit jamais la configuration du serveur d'API.

:::tabs
@tab Docker Compose
`config.env` contient déjà une ligne `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false` : passez cette ligne à `true` plutôt que d'en ajouter une seconde, car lorsqu'une variable apparaît deux fois, c'est la dernière ligne qui l'emporte. Exécutez ensuite `npm run start`, qui recrée les conteneurs avec la nouvelle valeur ; `docker compose restart` ne relit pas `config.env`. Chaque sonde fournie lit cette même ligne, qui s'applique donc à `probe-1` et, si votre stack exécute une seconde sonde, à `probe-2`.

```bash title="config.env"
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
```
@tab Kubernetes
Définissez-le pour chaque sonde dans votre fichier de valeurs et mettez à niveau la release. Chaque entrée sous `probes:` est une sonde distincte ; définissez-le donc sur chacune de celles qui doivent joindre des adresses privées :

```yaml title="values.yaml"
probes:
  one:
    allowPrivateNetworkMonitors: true
```
:::

Sur une sonde personnalisée, définissez `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` dans l'environnement propre à cette sonde et redémarrez-la. La valeur doit être exactement `true` ; toute autre, comme `TRUE` ou `1`, laisse l'interrupteur désactivé, et la sonde le signale par un avertissement au démarrage, quelle que soit la valeur de `LOG_LEVEL`.

Les sondes fournies sont des **sondes globales** : elles s'enregistrent avec le `REGISTER_PROBE_KEY` de l'instance, et chaque projet de l'instance peut les sélectionner. Activer l'interrupteur sur une sonde fournie permet donc aux moniteurs de **chaque projet de l'instance** de joindre des adresses privées à travers elle. C'est généralement ce que souhaite une installation pour une seule équipe. Là où les projets ne doivent pas partager cette portée – équipes distinctes ou clients que vous hébergez –, laissez-le désactivé sur les sondes fournies et déployez plutôt une sonde privée (personnalisée) dans chaque réseau, activée uniquement là.

Il y a une exception. Une sonde qui s'enregistre avec `REGISTER_PROBE_KEY` et a `BILLING_ENABLED=true` dans son propre environnement – une sonde globale du produit hébergé à inscription ouverte, où n'importe qui peut s'inscrire et où tous les projets partagent les sondes globales – reste uniquement publique même avec l'interrupteur activé, et journalise au démarrage un avertissement indiquant qu'elle ne le prend pas en compte. Les sondes fournies avec Docker Compose et le chart Helm reçoivent automatiquement le `BILLING_ENABLED` de l'instance ; donnez-le à toute autre sonde `REGISTER_PROBE_KEY` que vous exécutez pour une telle instance. Une sonde ne peut pas savoir autrement qu'elle est globale : une sonde globale créée dans le Tableau de bord admin et exécutée avec `PROBE_ID` et `PROBE_KEY` respecte donc l'interrupteur comme une sonde privée. Ne l'activez pas là si les projets ne doivent pas partager le réseau de cette sonde. Une sonde privée respecte l'interrupteur sur n'importe quelle instance.

Chaque sonde journalise au démarrage sa politique effective de réseau privé : si la surveillance du réseau privé est activée ou désactivée, et pourquoi. Une valeur qui n'est pas prise en compte, et une sonde globale que l'interrupteur ouvre à tous les projets, sont journalisées comme avertissements à tout `LOG_LEVEL`. La ligne habituelle activé ou désactivé, et le JSON « Probe environment » qui consigne la même décision sous `privateNetworkMonitors`, sont journalisés à `LOG_LEVEL=INFO`, la valeur par défaut du chart Helm ; Docker Compose est livré avec `LOG_LEVEL=ERROR`, définissez donc `LOG_LEVEL=INFO` pour les y voir. Consultez d'abord ce journal lorsqu'un moniteur sur une sonde que vous venez de modifier est toujours refusé.

L'activer n'ouvre **pas** le loopback, le link-local ni le point de terminaison des métadonnées cloud. Ceux-ci restent refusés sur chaque sonde, ce qui compte surtout pour les sondes qui s'exécutent dans un réseau qui n'appartient pas à l'auteur du moniteur.

> [!WARNING]
> Laissez-le désactivé sur les sondes que vous exploitez pour le compte d'autres personnes.

Behind an outbound proxy (`HTTPS_PROXY_URL`, `HTTP_PROXY_URL`), a probe sends its monitors' HTTP requests through it, apart from the hosts its `NO_PROXY` names, and a proxy outside your network usually cannot reach a private address. List those hosts in the probe's `NO_PROXY` as you list them for the server: by name, by a suffix such as `.corp.example` or by an address range such as `10.0.0.0/8`. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it. Every monitor on the probe reads the list the same way: see [Connecting through a proxy](/docs/probe/custom-probe#passer-par-un-proxy).

## Vérifier que cela fonctionne

Relancez le flux de travail ou le moniteur. S'il est toujours refusé, le message d'erreur nomme la barrière qui est fermée :

- _"...points to a private network address and is not allowed. Self-hosted instances can allow this by setting `ALLOW_PRIVATE_NETWORK_WEBHOOKS`..."_ – le réglage du serveur d'API manque.
- _"...is not allowed. This subscriber signed up on the status page, so its webhook must be on the public internet."_, ou _"...is not allowed. Use a webhook URL on the public internet."_ sur la page de statut elle-même – le webhook appartient à un abonné qui s'est inscrit sur la page de statut, ce qu'aucun réglage ne couvre. Faites-le plutôt ajouter par votre équipe comme abonné webhook, depuis le tableau de bord, avec une clé d'API ou par un flux de travail.
- _"...private network address... Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it."_ – une sonde privée (personnalisée) a exécuté le moniteur, et son interrupteur est désactivé. Notez qu'il se règle sur la sonde, pas sur le serveur d'API.
- _"...private network address... Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it (probes.<name>.allowPrivateNetworkMonitors in the Helm chart). This is a global probe, so that allows it for every project on this instance; otherwise, select a private probe deployed on that network."_ – une sonde fournie (globale) a exécuté le moniteur, et son interrupteur est désactivé. Activez-le pour cette sonde comme décrit ci-dessus si chaque projet de l'instance peut joindre ce réseau ; sinon, sélectionnez une sonde privée sur le moniteur.
- _"...Global probes cannot monitor private network addresses. Deploy and select a private probe for this target."_ – une sonde globale avec `BILLING_ENABLED=true` dans son environnement a exécuté le moniteur. Les sondes globales enregistrées automatiquement y restent uniquement publiques, quoi que dise leur interrupteur ; déployez une sonde privée dans le réseau de la cible et sélectionnez-la sur le moniteur.
- _"Monitor target host ... could not be reached."_ – un moniteur API, Website ou Page de statut externe dont la cible est un **nom d'hôte** le signale aussi bien quand le nom se résout vers une adresse refusée que quand le DNS échoue, pour qu'un moniteur ne puisse pas servir à cartographier les noms internes existants. Les détails d'erreur affichés avec lui mentionnent `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` dans les deux cas ; ils ne disent pas lequel s'est produit. Si le nom pointe vers une adresse privée, consultez dans le journal de démarrage de la sonde sa politique de réseau privé ; si elle est désactivée, la solution est la même que pour les messages ci-dessus. Avec `LOG_LEVEL=DEBUG`, la sonde journalise aussi la raison exacte de chaque nom refusé.
- _"Request URL could not be reached."_ – la même règle pour un moniteur **Code JavaScript personnalisé** : un script qui interroge un **nom d'hôte** obtient ce message aussi bien quand le nom se résout vers une adresse refusée que quand le DNS échoue. Avec `LOG_LEVEL=DEBUG`, la sonde journalise la raison exacte.
- _"Webhook URL could not be reached."_ ou, depuis un flux de travail, _"Request URL could not be reached."_ – l'instance tourne avec `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true` (ou `BILLING_ENABLED=true`), donc un **nom d'hôte** refusé n'est pas expliqué : il s'est soit résolu vers une adresse refusée, soit pas résolu du tout. Avec `LOG_LEVEL=DEBUG`, l'application ou le worker journalise lequel, ainsi que l'adresse.
- _"...points to a private, loopback, or link-local address and is not allowed."_ – la cible est dans le niveau interdit. Pour un webhook, nommez l'hôte ou le CIDR exact dans `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` si vous en avez vraiment besoin. Pour un moniteur, il n'y a pas de dérogation.
- _"...hostname could not be resolved via DNS."_ – le conteneur ne parvient pas à résoudre le nom. Vérifiez qu'il partage un réseau avec la cible.

## Notes de sécurité

Ouvrir cet accès change réellement ce que votre instance OneUptime peut être amenée à joindre ; mieux vaut donc le faire délibérément :

- **Préférez la liste d'autorisation à l'interrupteur global.** Nommer `mattermost.internal` est une autorisation bien plus restreinte qu'ouvrir toutes les adresses RFC-1918.
- **Quiconque peut créer un flux de travail ou un moniteur API, Website, External Status Page ou Custom JavaScript Code, ou ajouter un abonné à une page de statut, peut joindre tout ce que vous avez autorisé.** Traitez l'appartenance à ces projets en conséquence.
- **Le corps de la réponse revient.** Un composant API de flux de travail renvoie le statut, les en-têtes et le corps dans le journal du flux de travail ; un hôte autorisé est donc lisible, pas seulement accessible en écriture.
- **Les redirections ne sont jamais suivies** sur les requêtes de webhook ; un hôte public autorisé ne peut donc pas renvoyer le serveur vers un hôte interne lors d'un second saut.
- **OneUptime se connecte à l'adresse qu'il a vérifiée.** Le nom d'hôte d'un webhook est résolu une fois, quand son URL est vérifiée, et la requête part vers une adresse que cette résolution a approuvée : un nom qui répond autrement un instant plus tard (DNS rebinding) ne reçoit donc jamais la connexion. TLS vérifie toujours le certificat par rapport au nom de l'URL.
- **Derrière un proxy sortant, c'est le proxy qui se connecte.** Si le serveur d'API passe par un proxy défini dans `HTTPS_PROXY`, `HTTP_PROXY` ou `ALL_PROXY` (hors des hôtes de `NO_PROXY`), les webhooks continuent de passer par lui : OneUptime vérifie toujours l'adresse d'abord et ne suit jamais de redirection, mais c'est le proxy qui résout le nom et établit la connexion. Refusez les destinations privées et link-local sur le proxy lui-même, `169.254.169.254` avant tout.
- **Limitez par sonde plutôt qu'à l'échelle de l'instance quand c'est possible.** Une sonde déployée dans un réseau est une autorisation plus étroite que l'ouverture du trafic sortant du serveur d'API.

## Étapes suivantes

:::cards
- [Sondes personnalisées](/docs/probe/custom-probe): Exécuter une sonde dans le réseau qu'elle doit vérifier.
- [Configuration des flux de travail](/docs/workflows/configuration): Ce que les étapes de flux de travail peuvent joindre et faire.
- [Fournisseurs de LLM](/docs/ai/llm-provider): Connecter OneUptime AI à un modèle de votre réseau.
- [Architecture](/docs/self-hosted/architecture): Quelle partie d'une installation auto-hébergée établit chaque connexion.
- [Derrière un VPN ou un pare-feu](/docs/self-hosted/behind-a-firewall): Dans l'autre sens : ce qui atteint votre serveur depuis l'extérieur.
:::
