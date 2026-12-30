# CrowdSec

Recevez les alertes de [CrowdSec](https://www.crowdsec.net/) dans les événements de sécurité de OneUptime à mesure que CrowdSec les lève, bloquez avec CrowdSec les adresses de la liste de blocage de votre projet, et confrontez vos événements aux adresses que CrowdSec bannit. Le plugin de notification de CrowdSec lui-même envoie chaque alerte à une connexion CrowdSec, qui ouvre des dossiers à partir des détections de CrowdSec. Une fois le blocage activé, OneUptime bannit chaque adresse et chaque réseau que vous bloquez via la Local API de CrowdSec, soumet à un défi par captcha là où vos bouncers peuvent en afficher un, et chaque bouncer qui lit la Local API l'applique. Quand CrowdSec bannit lui-même l'une de vos propres adresses, OneUptime le signale aussitôt. Un flux de renseignements sur les menaces lit les décisions de CrowdSec comme le fait un bouncer, si bien qu'une authentification ou une session VPN depuis une adresse que CrowdSec a bannie ailleurs correspond elle aussi.

:::cards
- [Configurer la connexion](#configurer-la-connexion): Une connexion, et la notification qui lui envoie les alertes de CrowdSec.
- [Ce qui est reçu](#ce-qui-est-reçu): Comment chaque alerte CrowdSec devient un événement de sécurité.
- [Bloquer des adresses avec CrowdSec](#bloquer-des-adresses-avec-crowdsec): Bannir dans CrowdSec les adresses et les réseaux de votre liste de blocage, ou les soumettre à un défi par captcha.
- [Votre propre AC, et les machines avec un certificat](#une-local-api-derrière-votre-propre-ac): Joindre une Local API signée par votre propre AC, et se connecter avec un certificat TLS.
- [Quand CrowdSec bannit votre propre adresse](#quand-crowdsec-bannit-lune-de-vos-propres-adresses): Le dossier qu'il ouvre, et la correction.
- [Lire les décisions de CrowdSec](#lire-les-décisions-de-crowdsec): Les adresses que CrowdSec bannit, sa liste de blocage communautaire comprise, comme flux de renseignements sur les menaces.
- [Lire les listes de blocage de CrowdSec](#lire-les-listes-de-blocage-de-crowdsec): Les listes que sert la CrowdSec Console, comme flux de renseignements sur les menaces.
- [Dépannage](#dépannage): Ce que signifie chaque erreur, et ce qu'il faut changer.
:::

## Fonctionnement

```mermaid title="D'une alerte CrowdSec à un événement de sécurité"
flowchart TB
    crowdsec["CrowdSec lève<br/>une alerte"] --> profile["Un profil l'envoie<br/>à la notification<br/>oneuptime"]
    profile --> post["Le plugin http<br/>l'envoie à la<br/>connexion"]
    post --> event["Elle est stockée comme<br/>Detection Finding"]
```

La Local API de CrowdSec remet chaque alerte qu'un profil envoie à une notification au plugin de cette notification. La notification de la connexion utilise le plugin `http` de CrowdSec : il envoie l'alerte, dans le JSON propre à CrowdSec, à l'ingestion des événements de sécurité avec votre clé d'ingestion, en nommant la connexion. OneUptime la stocke comme un événement [OCSF](https://schema.ocsf.io/) Detection Finding (classe `2004`), la confronte à vos règles de détection, et ouvre un dossier à partir de chacune des détections propres à CrowdSec qui atteint le niveau **Ouvrir des dossiers à partir de** de la connexion. Rien n'est interrogé : une alerte arrive quelques secondes après que CrowdSec l'a levée.

## Avant de commencer

- Dans OneUptime, le rôle Propriétaire du projet, Administrateur du projet ou Administrateur de la sécurité. Les rôles Membre de la sécurité et Lecteur de la sécurité voient les connexions, mais ne peuvent pas les modifier.
- CrowdSec 1.5 ou ultérieur, avec sa Local API et le plugin de notification `http` qu'il fournit. Cette page est écrite pour CrowdSec v1.8.2.
- Le HTTPS sortant de l'hôte qui exécute la Local API de CrowdSec vers votre OneUptime.
- Pour bloquer aussi des adresses : une Local API que OneUptime peut joindre, et une machine pour OneUptime, avec un mot de passe ou un certificat client TLS (voir [Bloquer des adresses avec CrowdSec](#bloquer-des-adresses-avec-crowdsec)).
- Pour lire les décisions de CrowdSec : une Local API que OneUptime peut joindre, et un bouncer pour OneUptime (voir [Lire les décisions de CrowdSec](#lire-les-décisions-de-crowdsec)).

## Configurer la connexion

:::steps
### Ajouter la connexion dans OneUptime

Ouvrez **Produits → Événements de sécurité → Connexions** (`/dashboard/{projectId}/security-events/connections`), cliquez sur **Ajouter une connexion**, choisissez **CrowdSec**, et cliquez sur **Suivant**. Pour recevoir seulement les alertes, laissez vides tous les réglages du tableau ci-dessous ; pour bloquer aussi des adresses, remplissez-les.

### La tester avant d'enregistrer

Cliquez sur **Tester ces paramètres** sous **Tester avant d'enregistrer**. Sans Local API renseignée, le test le dit et ne contacte rien ; avec une Local API, il la joint et se connecte en tant que la machine, et n'enregistre rien. Cliquez ensuite sur **Suivant**, donnez à la connexion un **Nom** à l'étape **Alertes**, choisissez la valeur de **Ouvrir des dossiers à partir de**, et créez-la.

### Enregistrer la notification sur l'hôte CrowdSec

Créer la connexion ouvre son **Envoyer les alertes**, que vous rouvrez ensuite depuis la ligne de la connexion. Sous **Choisir une clé d'ingestion**, choisissez une clé, puis enregistrez la notification affichée, avec votre clé et votre connexion déjà renseignées, sur l'hôte qui exécute la Local API de CrowdSec :

```yaml title="/etc/crowdsec/notifications/oneuptime.yaml"
type: http
name: oneuptime

# info or quieter: at debug, CrowdSec logs each request's headers.
log_level: info

format: |
  {{.|toJson}}

url: https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=crowdsec
method: POST
headers:
  Content-Type: application/json
  x-oneuptime-token: YOUR_INGESTION_TOKEN
```

### Envoyer les alertes de vos profils à cette notification

Dans `/etc/crowdsec/profiles.yaml`, ajoutez `oneuptime` aux `notifications` de chaque profil dont OneUptime doit recevoir les alertes, puis rechargez CrowdSec :

```yaml title="/etc/crowdsec/profiles.yaml"
notifications:
  - oneuptime
```

```bash
sudo systemctl reload crowdsec
```

### Envoyer une alerte de test

```bash
sudo cscli notifications test oneuptime
```

**Envoyer les alertes** indique quand elle arrive, et **Voir les alertes** l'ouvre dans les événements de sécurité. C'est un événement de gravité Informational, qui n'ouvre aucun dossier.
:::

| Réglage | Ce qu'il faut saisir |
| --- | --- |
| **URL de la Local API** | Uniquement pour bloquer des adresses : où OneUptime joint la Local API de CrowdSec, par exemple `https://crowdsec.example.com:8080`. Utilisez `https` dès que la connexion traverse un réseau. |
| **ID de machine** | Uniquement pour bloquer des adresses : la machine sous laquelle OneUptime se connecte avec un mot de passe, ajoutée sur l'hôte CrowdSec avec `sudo cscli machines add oneuptime --auto -f -`. Une machine qui se connecte avec un certificat n'en a pas besoin. |
| **Bloquer des adresses avec CrowdSec** | Désactivé sur une nouvelle connexion. Activé, il bannit dans CrowdSec les adresses, les plages et les réseaux de votre liste de blocage, et nécessite l'URL de la Local API et une machine (voir [Bloquer des adresses avec CrowdSec](#bloquer-des-adresses-avec-crowdsec)). |
| **Défi par captcha** | Désactivé sur une nouvelle connexion. Activé, un défi est une décision captcha dans CrowdSec. Ne l'activez que si vos bouncers peuvent afficher un captcha : un bouncer de pare-feu ne le peut pas, et laisse passer l'adresse (voir [Défi par captcha](#défi-par-captcha)). |
| **Mot de passe de la machine** | Uniquement pour bloquer des adresses : le mot de passe que `cscli` a affiché pour la machine. Laissez-le vide pour une machine qui se connecte avec un certificat. Il est chiffré, jamais renvoyé par l'API et plus jamais affiché. Remplacez-le avec **Mettre à jour les identifiants** sur la connexion. |
| **Certificat de l'AC** | Sous **Plus de champs**, facultatif : le certificat de votre propre AC, en PEM, quand elle a signé le certificat de la Local API. OneUptime vérifie alors le certificat de la Local API par rapport à lui (voir [Une Local API derrière votre propre AC](#une-local-api-derrière-votre-propre-ac)). |
| **Certificat client** | Sous **Plus de champs**, facultatif : pour une machine qui se connecte avec un certificat TLS au lieu d'un mot de passe, son certificat en PEM. |
| **Clé client** | Sous **Plus de champs**, avec le certificat client : sa clé privée en PEM, sans phrase secrète. Chiffrée comme le mot de passe. |

L'étape **Alertes** contient aussi une **Description** facultative, et **Activé**, qui est activé au départ. Une connexion qui n'est pas activée conserve comme événements les alertes qu'elle reçoit, et n'en ouvre aucun dossier.

Dans un conteneur, la notification va dans le répertoire monté sur `/etc/crowdsec/notifications/`, et un redémarrage du conteneur la lit. Une installation Kubernetes la déclare dans ses valeurs Helm sous `config.notifications`, avec `profiles.yaml` à côté sous `config`.

## Ce qui est reçu

Chaque alerte que CrowdSec envoie devient un événement Detection Finding (classe OCSF `2004`), avec le fournisseur et le produit `CrowdSec` :

| Champ CrowdSec | Colonne OneUptime |
| --- | --- |
| `uuid`, ou un hachage pour une alerte qui n'en a pas | UID de l'événement, qui sert aussi à écarter les doublons |
| `stop_at`, ou `start_at` | Heure de l'événement |
| `scenario` | ID de la règle, et le nom de la règle : le titre du scénario sur le CrowdSec Hub, ou son nom |
| `source.ip`, ou `source.value` d'une alerte `Ip` | IP principale |
| `target_fqdn` ou `target_host` de l'alerte ou de ses événements, sinon la `machine` que nomment ses événements | Hôte cible |
| `target_user`, `target_uri` | Utilisateur et ressource cibles |
| Le `type` de la première décision | Statut : `Blocked` pour un bannissement, `Challenge` pour un captcha, `Logged` sans décision ou en mode simulation |
| Le comportement du scénario | Gravité, et ses tactiques et techniques MITRE ATT&CK |
| Tout le reste, comme `source.cn`, `source.as_name` et `events_count` | `attributes` : les champs de l'alerte aplatis en clés pointées, ses 10 premiers événements en entier, et la lecture de OneUptime sous `crowdsec.` |

Une alerte CrowdSec n'a pas de gravité propre : OneUptime la déduit donc de ce que le scénario détecte, tel que le CrowdSec Hub l'étiquette (`ssh:bruteforce`, `http:exploit`) :

| Comportement | Gravité |
| --- | --- |
| Un exploit, comme une CVE ou ce que le composant AppSec a bloqué, ou ce que fait un attaquant une fois à l'intérieur | High |
| Force brute, déni de service, fraude, connexion impossible, ou un comportement que OneUptime ne sait pas classer | Medium |
| Scans, sondages, explorations, bots, spam et modifications relevées par l'audit cloud | Low |
| Les scénarios de test propres à CrowdSec | Informational |

Avec **Ouvrir des dossiers à partir de** sur **Élevé et au-dessus**, les exploits de CrowdSec ouvrent des dossiers, et ses bannissements quotidiens de scanners et de devineurs de mots de passe restent des événements pour vos règles de détection. Seules les détections propres à CrowdSec ouvrent des dossiers. Une décision ajoutée par quelqu'un avec `cscli` ou dans la Console de CrowdSec, une adresse d'une liste de blocage CrowdSec, l'alerte de test et les propres bannissements de OneUptime qui reviennent sont Informational, et n'en ouvrent aucun. Une alerte envoyée deux fois, comme le fait `cscli notifications reinject`, est stockée une seule fois.

## Bloquer des adresses avec CrowdSec

Activez **Bloquer des adresses avec CrowdSec** sur une connexion, et les adresses, les plages et les réseaux de la [liste de blocage](/docs/telemetry/security-cases#liste-de-blocage) de votre projet sont bannis dans CrowdSec. Chaque bouncer qui lit sa Local API, comme ses bouncers de pare-feu, nginx et Traefik, bloque une adresse ou une plage là où il s'exécute, comme il bloque les propres bannissements de CrowdSec. Les blocages passent par les mêmes approbations, les mêmes limites de réponse automatique et le même **Lever** que partout ailleurs où votre liste de blocage est appliquée.

L'interrupteur est désactivé sur une nouvelle connexion. Pour l'activer :

1. Sur l'hôte CrowdSec, ajoutez une machine pour OneUptime ; la commande affiche son mot de passe :

   ```bash
   sudo cscli machines add oneuptime --auto -f -
   ```

2. Permettez à OneUptime de joindre la Local API, qui écoute sur `127.0.0.1:8080` sauf indication contraire : réglez `api.server.listen_uri` dans le `config.yaml` de CrowdSec, servez-la en TLS ou derrière un proxy `https`, et laissez passer les adresses de OneUptime dans votre pare-feu.
3. Modifiez la connexion, renseignez **URL de la Local API** et **ID de machine**, mettez le mot de passe dans **Mot de passe de la machine**, activez **Bloquer des adresses avec CrowdSec**, et enregistrez. Une machine qui se connecte avec un certificat TLS fournit plutôt son **Certificat client** et sa **Clé client** (voir [Se connecter avec un certificat TLS](#se-connecter-avec-un-certificat-tls)). **Tester la connexion** vérifie alors que la machine se connecte et lit les bannissements de OneUptime, sans rien modifier.

Comment un bannissement est créé, et comment il prend fin :

- Chaque blocage est une décision de bannissement, créée comme `cscli decisions add` en crée une, sous le scénario `oneuptime/blocklist`. CrowdSec la conserve comme une décision manuelle : elle n'est donc jamais partagée avec la Central API de CrowdSec, sauf si vous partagez les décisions manuelles. OneUptime ne lit et ne supprime que ses propres bannissements, jamais un bannissement créé par une personne ou par CrowdSec.
- Un blocage avec une fin est un bannissement jusqu'à exactement cette fin, et CrowdSec le lève alors de lui-même, que OneUptime puisse le joindre ou non. Un blocage valable jusqu'à sa levée est un bannissement de 7 jours, renouvelé dès qu'il reste 3 jours ou moins : un bannissement que OneUptime ne maintient plus prend donc fin en une semaine.
- **Lever** supprime le bannissement en moins d'une minute. Un bannissement supprimé dans CrowdSec, par `cscli decisions delete` ou un flush, est recréé en quelques minutes tant que le blocage dure.
- Une adresse ou une plage présente sur l'une des listes d'autorisation de CrowdSec n'est jamais bannie : le blocage l'indique comme non appliqué à cet endroit, en nommant la liste d'autorisation, et un bannissement déjà créé est supprimé dès qu'une liste d'autorisation contient l'adresse.
- Les propres adresses de votre projet, comme vos **Proxys de confiance**, vos répartiteurs de charge et vos réseaux en périphérie, ne sont jamais bloquées nulle part, CrowdSec compris. Quand CrowdSec en bannit une lui-même, OneUptime le signale (voir [Quand CrowdSec bannit l'une de vos propres adresses](#quand-crowdsec-bannit-lune-de-vos-propres-adresses)).
- Un domaine, une URL ou un fichier n'est pas envoyé à CrowdSec.

Quand la Local API est injoignable, rien ne change dans CrowdSec : les bannissements qu'il détient restent, et prennent fin quand ils prennent fin. **Appliqué sur** dans la **Liste de blocage** indique quand CrowdSec a détenu chaque blocage pour la dernière fois, et sous quelle forme il le détient, et OneUptime réessaie après 1 minute, puis attend deux fois plus longtemps à chaque fois, jusqu'à 30 minutes. Un nouveau blocage attend de pouvoir être créé.

### Défi par captcha

Un défi - **Soumettre ce réseau à un défi** dans Campagnes, **Défi à la place** sur un dossier, une politique de réponse automatique qui soumet à un défi - est une décision `captcha` dans CrowdSec dès que vous activez **Défi par captcha** sur la connexion. Elle est créée, relue, renouvelée et levée comme un bannissement. Seuls certains bouncers affichent un captcha :

| Bouncer | Ce qu'il fait d'une décision `captcha` |
| --- | --- |
| nginx, OpenResty | Affiche un captcha dès qu'il a les clés d'un fournisseur de captcha (`CAPTCHA_PROVIDER`, `SITE_KEY`, `SECRET_KEY`). D'ici là, il fait ce que dit son `FALLBACK_REMEDIATION` : bannir, sauf si vous l'avez changé. |
| Traefik | Affiche un captcha dès que son fournisseur de captcha est défini (`captchaProvider`, `captchaSiteKey`, `captchaSecretKey`), et bannit l'adresse d'ici là. |
| Cloudflare Worker | Affiche Cloudflare Turnstile, dans chaque zone dont les `actions` incluent `captcha`. |
| Pare-feu | Rien : il n'applique que des bannissements (`supported_decisions_types: [ban]`), et laisse passer l'adresse. |

Quand le commutateur est désactivé, un défi n'est pas appliqué dans CrowdSec, et son **Appliqué sur** indique comment changer cela. Le défi d'une politique de réponse automatique, qui se rabat sur un blocage là où un défi ne peut pas être détenu, y est plutôt un bannissement.

### Les réseaux par leur AS

Un réseau entier par son AS, tel que **Soumettre ce réseau à un défi** dans Campagnes le soumet à un défi, est dans CrowdSec une décision de portée `AS`, dont la valeur est le seul numéro (`64500` pour `AS64500`) : un captcha dès que **Défi par captcha** est activé, et un bannissement pour un blocage du réseau. Elle est relue, renouvelée et levée comme la décision d'une adresse. Seul un bouncer qui demande à la Local API les décisions d'AS l'applique, comme le bouncer Cloudflare Worker, qui compare l'AS de chaque requête. Les bouncers de pare-feu, nginx, OpenResty et Traefik ne lisent que des adresses et des plages, et le **Appliqué sur** du blocage l'indique.

## Une Local API derrière votre propre AC

Quand la Local API sert un certificat signé par votre propre AC (`api.server.tls.cert_file` dans le `config.yaml` de CrowdSec), collez le certificat de cette AC dans **Certificat de l'AC**, sous **Plus de champs** à l'étape **Identifiants**, avec une **URL de la Local API** qui commence par `https`. OneUptime vérifie alors le certificat de la Local API par rapport à cette seule AC, son nom et ses dates toujours vérifiés, et ne saute jamais la vérification. Sans lui, le certificat de la Local API est vérifié par rapport aux AC auxquelles OneUptime fait confiance pour chaque requête.

### Se connecter avec un certificat TLS

Une machine peut se connecter avec un certificat client TLS au lieu d'un mot de passe, le mTLS de CrowdSec. Aucune commande `cscli` ne l'ajoute : la Local API crée la machine la première fois qu'elle se connecte, déjà validée, sous le nom `<the certificate's CN>@<OneUptime's address>`, quand :

- `api.server.tls.ca_cert_path` dans `config.yaml` nomme l'AC qui a signé le certificat ;
- l'OU du certificat est l'une de celles que liste `api.server.tls.agents_allowed_ou` : `agent-ou`, sauf si vous l'avez changé.

Par exemple, avec le certificat et la clé de votre AC :

```bash
printf 'extendedKeyUsage=clientAuth\n' > client.ext
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout oneuptime.key -out oneuptime.csr -subj "/OU=agent-ou/CN=oneuptime"
openssl x509 -req -in oneuptime.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 365 -extfile client.ext -out oneuptime.crt
```

Collez `oneuptime.crt` dans **Certificat client** et `oneuptime.key` dans **Clé client**, laissez **ID de machine** et **Mot de passe de la machine** vides, et enregistrez. OneUptime conserve les deux comme il conserve un mot de passe : chiffrés, jamais renvoyés par l'API. Une clé protégée par une phrase secrète est refusée : enregistrez-la sans, avec `openssl pkey -in oneuptime.key -out oneuptime-plain.key`. **Tester la connexion** nomme la machine sous laquelle la Local API l'a connecté.

## Quand CrowdSec bannit l'une de vos propres adresses

OneUptime ne bloque jamais une adresse que votre projet considère comme la sienne - ses **Proxys de confiance**, répartiteurs de charge, réseaux en périphérie, sondes et les adresses que nomment ses enregistrements -, ni dans CrowdSec ni ailleurs. CrowdSec prend toutefois ses propres décisions : un scénario qui se déclenche sur le trafic que transmet votre propre proxy peut bannir l'adresse du proxy, et chaque bouncer coupe alors tous ceux qui sont derrière.

Quand une alerte que CrowdSec envoie contient une décision sur l'une de ces adresses - la sienne, celle d'une personne ou celle d'une liste -, OneUptime le signale aussitôt :

- l'événement de sécurité de l'alerte commence par là, comme dans `CrowdSec banned your own address 203.0.113.10.`, et dit ce qu'est l'adresse ; ses attributs `oneuptime.crowdsec.own_address` la nomment ;
- un dossier à part s'ouvre, High, quel que soit le réglage **Ouvrir des dossiers à partir de** de la connexion, et un bannissement ultérieur de l'adresse s'y ajoute tant qu'il est ouvert. Une connexion qui n'est pas activée n'en ouvre aucun ;
- vos Administrateurs de la sécurité, ou vos Propriétaires du projet s'il n'y en a aucun, reçoivent par e-mail un lien vers le dossier.

Une adresse privée ne compte que là où l'un de vos enregistrements la nomme, comme une plage de proxys de confiance : le `crowdsecurity/whitelists` de CrowdSec lui-même écarte les plages privées par défaut. Ce qui protège une adresse n'est nommé que là où tous ceux qui lisent le dossier peuvent le voir, si bien que le nom d'un hôte ou d'une ressource cloud est omis.

Le **Plan de réponse** du dossier contient la correction :

1. **Lever le bannissement de CrowdSec** met fin, via la connexion, à chaque décision en vigueur sur l'adresse, quel qu'en soit l'auteur : un clic tant que **Bloquer des adresses avec CrowdSec** est activé, pour les Propriétaires du projet, les Administrateurs du projet et les Administrateurs de la sécurité. Sinon, l'étape donne la commande à exécuter sur l'hôte CrowdSec :

   ```bash
   sudo cscli decisions delete --ip 203.0.113.10
   ```

2. Mettez l'adresse sur une liste d'autorisation sur l'hôte CrowdSec (CrowdSec 1.6.8 ou ultérieur), pour qu'elle ne soit plus jamais bannie. L'ajouter lève aussi aussitôt les décisions de CrowdSec sur elle :

   ```bash
   sudo cscli allowlists create oneuptime-own-addresses -d "Your own addresses, from OneUptime"
   sudo cscli allowlists add oneuptime-own-addresses 203.0.113.10 -d "Your own address, from OneUptime"
   ```

Si l'adresse est celle d'un proxy, CrowdSec l'a bannie parce qu'il a lu les requêtes du proxy comme les siennes : faites journaliser au serveur web derrière le proxy l'adresse client de chaque requête (son `X-Forwarded-For`), pour que CrowdSec juge le client.

## Lire les décisions de CrowdSec

Un [flux de renseignements sur les menaces](/docs/telemetry/threat-intelligence) de source **Décisions CrowdSec** lit les décisions que détient votre Local API, comme l'un de ses bouncers les lit, et confronte le reste de vos événements à elles : une authentification, une session VPN ou un flux réseau depuis une adresse que CrowdSec bannit correspond, même si CrowdSec ne l'a jamais vu. Il lit chaque décision, quel qu'en soit l'auteur : les propres détections de CrowdSec, la liste de blocage communautaire que seul un Security Engine reçoit, la Console et les listes de blocage auxquelles elle s'abonne, et une personne avec `cscli decisions add`.

:::steps
### Ajouter un bouncer pour OneUptime

Sur l'hôte CrowdSec, ajoutez un bouncer propre à OneUptime ; la commande affiche sa clé API :

```bash
sudo cscli bouncers add oneuptime-threat-intel
```

La clé d'un bouncer ne fait que lire des décisions. Ne réutilisez jamais la clé d'un autre bouncer : la Local API retient où en est chaque bouncer dans ses décisions, et deux lecteurs d'une même clé manqueraient chacun ce qui a été envoyé à l'autre.

### Permettre à OneUptime de joindre la Local API

La Local API écoute sur `127.0.0.1:8080` sauf indication contraire : réglez `api.server.listen_uri` dans le `config.yaml` de CrowdSec, servez-la en TLS ou derrière un proxy `https`, et laissez passer les adresses de OneUptime dans votre pare-feu. Un flux vérifie le certificat de la Local API par rapport aux AC auxquelles OneUptime fait confiance pour chaque requête, et n'accepte aucun certificat d'AC qui lui soit propre : une Local API signée par votre propre AC est lue par une connexion (voir [Une Local API derrière votre propre AC](#une-local-api-derrière-votre-propre-ac)), pas par un flux.

### Créer le flux

Ouvrez **Produits → Événements de sécurité → Détections → Renseignement sur les menaces**, cliquez sur **Créer : Flux de renseignements sur les menaces**, choisissez **Décisions CrowdSec**, et renseignez son **URL de la Local API**, comme l'`api_url` d'un bouncer, ainsi que la **Clé API du bouncer**. Un nouveau flux CrowdSec est lu toutes les 5 minutes.
:::

Comment le flux lit les décisions :

- Par le flux de décisions, `GET /v1/decisions/stream`, comme un bouncer : chaque décision en vigueur à sa première interrogation puis une fois par jour (`startup=true`), et entre-temps ce qui a changé depuis la dernière interrogation. Il demande toutes les décisions (`dedup=false`), d'adresses et de plages, et aucune de celles de OneUptime (`scenarios_not_containing=oneuptime/`).
- Chaque décision est un indicateur, nommé d'après son scénario, tant que la décision dure : il cesse de correspondre quand la décision prend fin, interrogé ou non. Une décision supprimée avec `cscli decisions delete` cesse de correspondre à l'interrogation suivante.
- Chaque adresse comprise dans une décision portant sur une plage, comme celles que créent les listes de blocage de la Console, y correspond. Une décision en simulation, que CrowdSec n'applique nulle part, n'est pas lue.
- Les propres bannissements de OneUptime, créés sous le scénario `oneuptime/blocklist` quand [Bloquer des adresses avec CrowdSec](#bloquer-des-adresses-avec-crowdsec) est activé, ne sont jamais relus comme indicateurs : un blocage ne revient donc jamais sous forme de renseignement qui le bloquerait à nouveau.
- Quand une interrogation échoue, la Local API a peut-être déjà fait avancer le bouncer, donc l'interrogation suivante relit chaque décision. Il en va de même de la première interrogation après une nouvelle **URL de la Local API** ou une nouvelle **Clé API du bouncer**.

Les décisions appartiennent à CrowdSec : vous pouvez utiliser ce que reçoit votre Security Engine dans vos propres outils, mais jamais le redistribuer. Les indicateurs d'un flux ne sont confrontés qu'aux événements de son propre projet, et ne sont jamais partagés avec un autre projet.

## Lire les listes de blocage de CrowdSec

La CrowdSec Console sert les listes de blocage auxquelles votre organisation s'abonne sous forme d'intégration Raw IP List : une adresse par ligne, derrière un nom d'utilisateur et un mot de passe. Un [flux de renseignements sur les menaces](/docs/telemetry/threat-intelligence) les lit, et confronte vos événements à elles :

1. Dans la CrowdSec Console, créez une intégration Raw IP List. L'agrégation d'IP peut rester activée : chaque adresse comprise dans une plage qu'elle crée, comme `198.51.100.0/24`, y correspond. Copiez son endpoint, son nom d'utilisateur et son mot de passe.
2. Dans OneUptime, ouvrez **Produits → Événements de sécurité → Détections → Renseignement sur les menaces**, cliquez sur **Créer : Flux de renseignements sur les menaces**, et choisissez **Liste d'indicateurs**.
3. Collez l'endpoint comme **URL de la liste**, choisissez **Nom d'utilisateur et mot de passe** sous **Connexion**, et collez les deux. Avec l'offre Community de CrowdSec, qui autorise un téléchargement par jour, réglez **Intervalle d'interrogation (minutes)** sur `1440`.

Les listes appartiennent à CrowdSec : vous pouvez les utiliser dans vos propres outils, mais pas les redistribuer. OneUptime ne propose aucune liste qui lui soit propre.

## Tester la connexion

**Tester la connexion** sur la ligne d'une connexion, et **Tester ces paramètres** dans le formulaire, s'exécutent dans le processus de l'API, pas dans un worker d'arrière-plan. Ils effectuent ces vérifications, dans l'ordre :

| Vérification | Ce qu'elle vérifie |
| --- | --- |
| **Configuration** | Les réglages sont soit tous vides, soit nomment une Local API et une machine - son ID et son mot de passe, ou son certificat client et sa clé - et sont bien formés : chaque certificat en PEM, la clé client celle du certificat, et utilisés via `https`. Rien n'est contacté quand cela échoue. |
| **Reach CrowdSec's Local API** | `GET /health` répond, et via `https` son certificat est valide : signé par votre **Certificat de l'AC** quand vous en avez fourni un. Sans Local API renseignée, la vérification indique que la connexion reçoit seulement des alertes, et les trois suivantes ne sont pas exécutées. |
| **Sign in to the Local API** | `POST /v1/watchers/login` accepte la machine et son mot de passe, ou son certificat client, et nomme la machine sous laquelle elle s'est connectée. |
| **Read CrowdSec's allowlists** | `GET /v1/allowlists` répond, et combien d'adresses et de plages elles contiennent. Une Local API antérieure à 1.6.8, qui n'en a pas, réussit. |
| **Block with CrowdSec** | Seulement avec **Bloquer des adresses avec CrowdSec** activé : la machine peut relire les décisions de OneUptime, et combien sont en vigueur. La vérification ne modifie rien. |
| **Background workers**, **Security event storage** | Le côté de OneUptime lui-même : un processus prend les tâches de la file Worker, qui placent vos blocages dans CrowdSec, et le stockage des événements de sécurité, où vont les alertes de CrowdSec, répond. |
| **Alerts received** | Pour une connexion enregistrée : quand la dernière alerte est arrivée. Aucune pour l'instant est un avertissement, avec la façon d'envoyer une alerte de test. |

Un test ne bannit et ne supprime jamais rien. **Copier le rapport** copie la liste des vérifications en JSON, sans le mot de passe ni les jetons.

## Dépannage

La **Santé** de la connexion affiche **En attente d'alertes** jusqu'à l'arrivée de la première alerte, puis **Reçoit des alertes**, quel que soit le temps que met la suivante ; **Dossiers en pause** signifie que la connexion n'est pas activée. CrowdSec écrit ce que le plugin a répondu dans son propre journal, `/var/log/crowdsec.log`, sous la forme `HTTP server returned non 200 status code`.

:::details Aucune alerte n'arrive
- Exécutez `sudo cscli notifications list` : `oneuptime` doit être listée, et active dans un profil. Une notification qu'aucun profil ne nomme n'envoie rien.
- `401` : la clé d'ingestion dans `x-oneuptime-token` est absente, erronée ou expirée, et `422` : elle est désactivée. Choisissez une clé dans **Envoyer les alertes**, et copiez de nouveau la notification.
- `400` : l'adresse ne nomme aucune connexion CrowdSec de ce projet. Copiez l'adresse depuis **Envoyer les alertes** de la connexion : elle se termine par l'ID de la connexion.
- Rien du tout dans le journal : l'hôte CrowdSec ne peut pas joindre votre OneUptime. Vérifiez son HTTPS sortant, et son proxy.
:::

:::details Tester la connexion échoue à Reach CrowdSec's Local API
`CrowdSec Local API health check could not be completed` signifie que rien n'a répondu : la Local API écoute par défaut sur `127.0.0.1`, donc OneUptime ne peut pas la joindre tant que `api.server.listen_uri` et votre pare-feu ne le permettent pas. Un avertissement indiquant qu'elle répond en `http` signifie que le mot de passe de la machine traverse le réseau en clair : servez la Local API en TLS, ou placez un proxy `https` devant elle.
:::

:::details Tester la connexion échoue à Sign in to the Local API
`CrowdSec Local API login failed (HTTP 401)` se termine par ce qu'il faut faire : vérifiez l'ID de machine et le mot de passe avec `sudo cscli machines list`, validez une machine pas encore validée avec `sudo cscli machines validate oneuptime`, ou ajoutez une machine qui se connecte avec un mot de passe. Enregistrez un nouveau mot de passe avec **Mettre à jour les identifiants**.

Avec un certificat client, l'échec indique ce que la Local API attendait : une OU que liste `api.server.tls.agents_allowed_ou`, un certificat signé par l'AC de `api.server.tls.ca_cert_path`, ou aucune machine qui se connecte avec un mot de passe sous le même nom. Refaites le certificat comme dans [Se connecter avec un certificat TLS](#se-connecter-avec-un-certificat-tls), ou modifiez le `config.yaml` de la Local API.
:::

:::details Un certificat est refusé
`The Local API's certificate is signed by a CA OneUptime does not trust` : collez dans **Certificat de l'AC** le certificat de l'AC qui a signé `api.server.tls.cert_file`. Quand la connexion en contient déjà un, ce n'est pas celui de cette AC : collez le bon. Un certificat expiré, pas encore valide, ou qui n'est pas pour le nom de l'**URL de la Local API** est signalé comme tel : renouvelez-le, vérifiez les deux horloges, ou joignez la Local API par un nom que son certificat liste. OneUptime ne saute jamais la vérification.

`The Local API refused the client certificate` : signez-le avec l'AC de `api.server.tls.ca_cert_path`, ou faites-en un nouveau s'il a expiré ou est révoqué. Une clé protégée par une phrase secrète, ou qui n'est pas celle du certificat, est refusée avant que quoi que ce soit ne soit contacté.
:::

:::details Un blocage n'est pas appliqué dans CrowdSec
Survolez son **Appliqué sur** : il nomme une liste d'autorisation qui contient l'adresse, un défi que CrowdSec n'applique pas tant que **Défi par captcha** est désactivé, ou l'erreur de la Local API. Un blocage que CrowdSec détient indique sous quelle forme il le détient, et quels bouncers ne l'appliquent pas : un captcha n'est pas affiché par le bouncer de pare-feu, et un réseau par son AS n'est appliqué que par un bouncer qui lit les décisions d'AS. Tant que la Local API est injoignable, OneUptime continue d'essayer, et les bannissements que CrowdSec détient déjà restent en vigueur.
:::

:::details La Dernière erreur d'un flux Décisions CrowdSec indique que la Local API a refusé la clé API du bouncer
`HTTP 403: {"message":"access forbidden"}` : la Local API ne connaît aucun bouncer avec cette clé. Vérifiez-la avec `sudo cscli bouncers list`, ajoutez-en un avec `sudo cscli bouncers add oneuptime-threat-intel`, et enregistrez sa clé avec **Mettre à jour les identifiants** sur le flux. `could not be reached` signifie que OneUptime ne peut pas joindre l'**URL de la Local API** : voir [Lire les décisions de CrowdSec](#lire-les-décisions-de-crowdsec).
:::

:::details CrowdSec envoie ses alertes, mais aucune n'est stockée
OneUptime stocke ce qu'envoie CrowdSec dans la requête même qui l'apporte, que des workers d'arrière-plan tournent ou non : rien n'est stocké plus tard. Quand il ne peut pas stocker une alerte, il répond `503` avec `Retry-After`, et **Tester la connexion** montre une vérification **Security event storage** en échec. Sur une installation auto-hébergée, vérifiez que ClickHouse tourne et que l'application peut le joindre.
:::

## Étapes suivantes

:::cards
- [Événements de sécurité](/docs/telemetry/security-events): Rechercher, corréler et alerter sur ce qu'envoie CrowdSec.
- [Dossiers de sécurité](/docs/telemetry/security-cases): Traiter les dossiers qu'ouvrent les détections de CrowdSec, et bloquer depuis ceux-ci.
- [Renseignement sur les menaces](/docs/telemetry/threat-intelligence): Confronter vos événements aux décisions et aux listes de blocage de CrowdSec.
- [Présentation des intégrations](/docs/integrations/index): Les autres outils que vous pouvez connecter.
:::
