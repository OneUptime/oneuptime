# Surveillance de site web

Un moniteur de site web vérifie qu'une page web répond. À chaque vérification, une sonde demande l'URL de la page, et le moniteur passe hors ligne et déclare un incident quand la page ne répond pas ou répond avec une erreur. Pour appeler un point de terminaison avec une méthode, des en-têtes ou un corps, utilisez plutôt un [moniteur d'API](/docs/monitor/api-monitor).

> [!TIP]
> Vous débutez ? Suivez d'abord le guide : [Savoir quand votre site web ou votre API tombe](/docs/guides/website-down).

:::cards
- [Créer le moniteur](#créer-un-moniteur-de-site-web): Six étapes dans le tableau de bord.
- [Options de configuration](#options-de-configuration): Espaces réservés d'URL, redirections, certificats, délais d'expiration et nouvelles tentatives.
- [Critères de surveillance](#critères-de-surveillance): Ce qui compte comme disponible ou en panne, dès le départ.
- [Dépannage](#dépannage): Quand le moniteur et votre navigateur ne sont pas d'accord.
:::

## Fonctionnement

À chaque vérification, une sonde demande l'URL, suit les redirections et enregistre ce qui est revenu : le code de statut, le temps de réponse, les en-têtes et, quand un critère en a besoin, le corps. Une requête qui échoue, expire, répond avec un statut `4xx` ou `5xx`, ou prend plus de 10 secondes est retentée, jusqu'au nombre de nouvelles tentatives que vous autorisez. Ce n'est pas le cas si les critères du moniteur acceptent cette réponse telle quelle. OneUptime passe ensuite le résultat dans les critères du moniteur.

```mermaid title="Une vérification d'un site web"
flowchart TB
    subgraph probe["Sur la sonde"]
        direction TB
        request["Demander l'URL"] --> answer{"Réponse rapide<br/>sous 400 ?"}
        answer -->|"Non, tentatives restantes"| request
    end
    answer -->|"Oui, ou plus de tentatives"| criteria{"Critères,<br/>de haut en bas"}
    criteria -->|"Pas de réponse, 4xx ou 5xx"| down["Hors ligne, incident déclaré"]
    criteria -->|"2xx ou 3xx"| up["Opérationnel"]
```

Quand aucun des critères du moniteur ne lit le corps de la réponse (un filtre **Corps de la réponse** ou **Expression JavaScript**), la sonde envoie une requête `HEAD` au lieu d'un `GET`, et la répète en `GET` si le serveur refuse `HEAD`. Les journaux d'accès de votre serveur peuvent montrer l'un ou l'autre. Après qu'un serveur a répondu à `HEAD` par `405` ou `501`, ce moniteur envoie directement `GET` pendant l'heure qui suit. Un moniteur dont les critères ne comptent comme en ligne qu'un statut d'erreur, comme le `401` d'une page derrière une connexion, envoie toujours `GET`.

La sonde vérifie le certificat du site comme le fait un navigateur, y compris si son émetteur l'a révoqué. Un certificat révoqué fait échouer la vérification comme un certificat expiré : le moniteur passe hors ligne, et la cause de l'échec indique que le certificat a été révoqué. **Autoriser les certificats auto-signés** désactive ces vérifications pour le nom d'hôte du moniteur lui-même.

Une sonde qui a perdu sa propre connexion réseau ne rapporte aucun résultat, elle ne peut donc pas marquer votre site hors ligne.

## Avant de commencer

- **Un rôle qui peut créer des moniteurs** : Propriétaire du projet, Administrateur du projet, Membre du projet, Administrateur des moniteurs ou Membre des moniteurs, ou un rôle personnalisé avec l'autorisation Create Monitor.
- **Une sonde qui peut joindre le site.** Les sondes par défaut de votre projet sont choisies pour chaque nouveau moniteur. Si un pare-feu protège le site, autorisez les [adresses IP des sondes de OneUptime Cloud](/docs/configuration/ip-addresses). Les vérifications portent le `User-Agent` `OneUptime-Probe/<version>` : un filtre anti-bots peut donc les laisser passer sur le nom `OneUptime-Probe`. N'importe quel client peut envoyer ce nom, fiez-vous donc aux adresses là où vous les connaissez. Un site sur un réseau privé a besoin d'une [sonde personnalisée](/docs/probe/custom-probe) dans ce réseau, autorisée à joindre des adresses privées : voir [Accès au réseau privé](/docs/self-hosted/private-network-access).

## Créer un moniteur de site web

:::steps
### Commencer un nouveau moniteur

Allez dans **Moniteurs** et cliquez sur **Créer un moniteur**. Sous **Type de moniteur**, choisissez **Site web**.

### Saisir l'URL

Dans **URL du site web**, saisissez l'adresse complète de la page, y compris `https://`, comme `https://example.com`.

### Le nommer

Le **Nom** se remplit à partir de ce que vous avez saisi, par exemple `example.com`. Gardez-le ou saisissez le vôtre, comme `Marketing site`, puis cliquez sur **Suivant**.

### Le tester

Pour changer les redirections, les certificats, le délai d'expiration ou les nouvelles tentatives, ouvrez **Plus de champs** sous **Cible du moniteur** (voir [Options de configuration](#options-de-configuration)). Cliquez sur **Tester le moniteur** : le test démarre sur une sonde qui vérifie le moniteur. Choisissez-en une autre sous **Sélectionner la sonde** si vous le souhaitez, puis cliquez sur **Exécuter le test**. **Résultat du test du moniteur** montre ce que la sonde a reçu. Il dit aussi à quel critère la réponse correspond et ce qui s'ensuivrait : le statut, l'incident ou l'alerte, et qui est prévenu.

### Passer en revue les critères

**Critères** commence avec les [critères par défaut](#critères-par-défaut) : hors ligne quand le site ne répond pas ou répond avec une erreur, en ligne pour tout statut `2xx` ou `3xx`. Modifiez-les si besoin, puis cliquez sur **Suivant**.

### Choisir les sondes et créer

Gardez ou changez les **Sondes** et l'**Intervalle de surveillance** (il commence à **Toutes les 5 minutes**), puis cliquez sur **Créer un moniteur**. La page du moniteur s'ouvre.
:::

## Options de configuration

### URL du site web

La page à vérifier, sous forme d'URL complète avec son schéma : `https://example.com`, `https://example.com/pricing` ou `http://example.com:8080/health`. Vous pouvez placer un [secret de moniteur](/docs/monitor/monitor-secrets) dans l'URL sous la forme `{{monitorSecrets.NAME}}`, par exemple un jeton dans la chaîne de requête. L'erreur d'une vérification échouée ne nomme l'URL que par son schéma, son hôte et son port, comme `https://example.com`, si bien que le secret n'est jamais affiché.

### Espaces réservés d'URL dynamiques

Quand un CDN ou un proxy de cache se trouve devant le site, une sonde peut recevoir une réponse du cache au lieu de votre serveur. Pour passer le cache, ajoutez un espace réservé à l'URL ; la sonde le remplace par une nouvelle valeur à chaque vérification.

| Espace réservé | Remplacé par | Exemple de valeur |
| --- | --- | --- |
| `{{timestamp}}` | L'heure Unix actuelle, en secondes | `1719500000` |
| `{{random}}` | Une chaîne aléatoire et unique de 32 caractères hexadécimaux | `3f2b8c1d9e7a4b6c8d0e1f2a3b4c5d6e` |

Une URL avec un espace réservé :

```text
https://example.com/health?cb={{timestamp}}
```

Ce que la sonde demande lors de deux vérifications à cinq minutes d'intervalle :

```text
https://example.com/health?cb=1719500000
https://example.com/health?cb=1719500300
```

Utilisez `{{random}}` de la même façon : `https://example.com/health?nocache={{random}}`.

### Plus de champs

Ces réglages sont repliés sous **Plus de champs**, dans **Cible du moniteur**. L'en-tête replié les nomme et montre ceux que vous avez changés.

| Champ | Par défaut | Ce qu'il fait |
| --- | --- | --- |
| **Ne pas suivre les redirections** | Désactivé | Juger la première réponse au lieu de suivre les redirections. Voir [ci-dessous](#ne-pas-suivre-les-redirections). |
| **Autoriser les certificats auto-signés** | Désactivé | Ignorer la validation du certificat TLS pour le nom d'hôte du moniteur lui-même. |
| **Utiliser un certificat client (mTLS)** | Désactivé | Présenter un certificat client et une clé privée. Voir [Certificat client (mTLS)](#certificat-client-mtls). |
| **Délai d'expiration de la requête (secondes)** | `60` | Combien de temps attendre chaque tentative. Le maximum est de 60 secondes. |
| **Tentatives en cas d'échec** | Valeur par défaut de la sonde, généralement `3` | Combien de fois retenter une tentative échouée. Le maximum est 3. Voir [Nouvelles tentatives et délais](#nouvelles-tentatives-et-délais). |

#### Ne pas suivre les redirections

Par défaut, la sonde suit les redirections (`301`, `302`, `303`, `307` et `308`), jusqu'à 10, et juge la page sur laquelle elle aboutit. Activez **Ne pas suivre les redirections** pour juger plutôt la réponse de redirection elle-même, par exemple pour vérifier que `http://` redirige vers `https://`. Les [critères par défaut](#critères-par-défaut) comptent une réponse de redirection comme en ligne.

**Autoriser les certificats auto-signés** suit les redirections qui restent sur le nom d'hôte du moniteur lui-même. Une redirection vers un autre nom d'hôte est vérifiée comme d'habitude.

#### Certificat client (mTLS)

Si le site exige un TLS mutuel, activez **Utiliser un certificat client (mTLS)** et renseignez :

| Champ | Ce qu'il faut saisir |
| --- | --- |
| **Certificat client (PEM)** | Le certificat client encodé en PEM à présenter. |
| **Clé privée client (PEM)** | La clé privée correspondante, encodée en PEM. |
| **Phrase secrète de la clé privée client** | Facultatif. La phrase secrète, seulement si la clé privée est chiffrée. |

C'est l'équivalent des options `--cert` et `--key` de curl :

```bash
curl --cert client.crt --key client.key https://example.com/health
```

Pour garder la clé hors des réglages du moniteur, stockez le certificat et la clé comme [secrets de moniteur](/docs/monitor/monitor-secrets) et saisissez `{{monitorSecrets.NAME}}` dans ces champs. Les secrets sont insérés sur le serveur, et leurs valeurs n'apparaissent jamais dans le tableau de bord.

Le certificat client n'est présenté que tant que la requête reste sur l'origine de l'URL du moniteur (le même schéma, le même hôte et le même port). Après une redirection vers une autre origine, la sonde continue sans lui.

#### Nouvelles tentatives et délais

**Tentatives en cas d'échec** compte les nouvelles tentatives _après_ la première, donc `0` exécute la vérification une fois et `2` jusqu'à trois fois. Laissé vide, il utilise la valeur par défaut de la sonde : 3, sauf si `PROBE_MONITOR_RETRY_LIMIT` de la sonde indique autre chose. La sonde attend une seconde entre les tentatives. Une vérification doit tenir dans 90 % de l'intervalle de surveillance : chaque tentative dispose de tout le **Délai d'expiration de la requête (secondes)**, ou du temps restant s'il est plus court, et une tentative échouée n'est relancée que s'il reste le temps d'en faire une aussi longue. Un moniteur vérifié chaque minute, avec la valeur par défaut de 60 secondes, a droit à une seule tentative de 54 secondes quand rien ne répond.

Ces échecs sont retentés : erreurs de connexion, expirations, réponses `4xx` et `5xx`, et réponses plus lentes que 10 secondes. Ceux-ci ne le sont pas, parce que réessayer n'y change rien : une URL invalide ou bloquée, plus de 10 redirections et une réponse de plus de 512 Kio. Un statut `4xx` ou `5xx` que vos critères comptent comme en ligne ne l'est pas non plus, comme le `401` d'une page derrière une connexion ou le `404` d'une adresse qui doit rester introuvable. Une réponse plus lente que 10 secondes n'est retentée que si un critère lit le temps de réponse.

## Critères de surveillance

Les critères décident quand le site web compte comme en ligne, dégradé ou hors ligne, et si cela déclare un incident ou crée une alerte. Chaque critère vérifie un ou plusieurs filtres :

| Filtre | Conditions | Ce qu'il vérifie |
| --- | --- | --- |
| **En ligne** | **Vrai**, **Faux** | Si le site a répondu, quel que soit le code de statut. |
| **Code de statut de la réponse** | **Égal à**, **Différent de**, **Supérieur à**, **Inférieur à**, **Supérieur ou égal à**, **Inférieur ou égal à** | Le code de statut HTTP. |
| **Temps de réponse (en ms)** | **Supérieur à**, **Inférieur à**, **Supérieur ou égal à**, **Inférieur ou égal à** | Le temps qu'a pris la requête, redirections comprises. |
| **Corps de la réponse** | **Contient**, **Ne contient pas** | Du texte dans le corps de la réponse. La correspondance respecte la casse. |
| **En-tête de réponse** | **Contient**, **Ne contient pas** | Si la réponse a un en-tête avec ce nom. Saisissez le nom en minuscules, comme `x-cache`. |
| **Valeur de l'en-tête de réponse** | **Contient**, **Ne contient pas** | Si un en-tête a exactement cette valeur, comparée en minuscules, comme `no-store`. |
| **Expression JavaScript** | **S'évalue à vrai** | Une expression sur la réponse. Voir [Expressions JavaScript](/docs/monitor/javascript-expression). |
| **Délai de la requête dépassé** | **Vrai**, **Faux** | Si la requête a expiré à chaque tentative. |

**Ajouter un critère** ajoute un critère déjà nommé d'après son filtre, par exemple _Response Time (in ms) is above 3000_. Le nom change avec les filtres jusqu'à ce que vous saisissiez votre propre nom. Une description est facultative : pour en ajouter une, ouvrez les **Paramètres** du critère.

Avec deux filtres ou plus, **Condition de correspondance** décide si **Tous** doivent correspondre ou si **Au moins un** suffit. Les **Actions** d'un critère décident de ce qu'il fait : changer l'état du moniteur, créer une alerte, déclarer un incident, ou plusieurs de ces actions.

### Critères par défaut

Un nouveau moniteur de site web commence avec deux critères, il fonctionne donc sans rien changer :

- **Hors ligne** — le site web ne répond pas, ou répond avec un code de statut de `400` ou plus (ou inférieur à `200`). Le moniteur est marqué **Hors ligne** et un incident est créé. L'incident se résout de lui-même quand le site web revient.
- **En ligne** — le site web répond avec n'importe quel code de statut `2xx` ou `3xx`, comme `200`, `204` ou `301`. Le moniteur est marqué **Opérationnel**.

Dans la liste des critères, ils sont nommés d'après le moniteur : « Vérifier si _nom du moniteur_ est hors ligne » et « Vérifier si _nom du moniteur_ est en ligne ».

Ainsi, une page qui répond `204 No Content`, ou une redirection que vous surveillez avec **Ne pas suivre les redirections** activé, compte comme disponible. Si un seul code de statut signifie « en bonne santé » pour vous, modifiez les deux critères sur la page **Configuration → Critères** du moniteur : par exemple **Code de statut de la réponse** / **Égal à** / `200` dans le critère en ligne et **Différent de** / `200` dans le critère hors ligne, à la place des deux filtres de code de statut de chacun.

Les critères sont vérifiés de haut en bas, et le premier qui correspond décide de ce qui se passe.

Quand aucun ne correspond, le moniteur revient à son état par défaut : **Opérationnel**, sauf si vous en choisissez un autre sous **Plus de champs**, sous les critères. L'en-tête replié de **Plus de champs** montre de quel état il s'agit.

Les moniteurs créés avant que OneUptime change ces valeurs par défaut gardent les critères avec lesquels ils ont été créés, qui ne comptent que `200` comme en ligne. Les moniteurs créés via l'API ou Terraform utilisent les critères que vous envoyez.

### Évaluer sur une période

**Évaluer ce critère sur une période donnée** est une case à cocher sous un filtre, proposée pour **En ligne**, **Code de statut de la réponse**, **Temps de réponse (en ms)**, **Corps de la réponse**, **En-tête de réponse**, **Valeur de l'en-tête de réponse**, **Expression JavaScript** et **Délai de la requête dépassé**. Activez-la pour juger une fenêtre de vérifications passées au lieu de la dernière : choisissez une agrégation sous **Évaluer** et une fenêtre, de 2 minutes à 24 heures, sous **Pour les dernières**.

| Agrégation | Correspond quand |
| --- | --- |
| **Moyenne**, **Somme**, **Valeur maximale**, **Valeur minimale**, **Centile** | Cette valeur, sur la fenêtre, remplit la condition, comme le temps de réponse p95. Filtres numériques seulement. |
| **Toutes les valeurs** | Chaque vérification de la fenêtre remplit la condition. |
| **Au moins une valeur** | Au moins une vérification de la fenêtre remplit la condition. |
| **Comptage**, **Pourcentage**, **Changements d'état** | Le nombre de vérifications qui ont rempli la condition, leur part, ou le nombre de fois où elles sont passées de la remplir à ne plus la remplir, est comparé au nombre défini en dessous. |
| **Vérification précédente** | Cette vérification, comparée à la vérification précédente de la sonde comme réglé sous **Écart par rapport à la vérification précédente** : un temps de réponse supérieur de plus de 50 % à celle-ci, par exemple. Un filtre vrai ou faux correspond à la vérification qui a commencé à remplir la condition. |

L'option **Toutes les valeurs** ne correspond qu'une fois la fenêtre réellement couverte par des données. Un moniteur qui vient d'être créé, ou dont les vérifications ont cessé d'être enregistrées, n'a pas assez d'historique pour dire quoi que ce soit des N dernières minutes, donc le critère attend au lieu de correspondre sur la seule mesure qu'il possède. **Au moins une valeur** est le réglage pour « prévenez-moi dès qu'une seule vérification dépasse le seuil » et se déclenche toujours immédiatement.

Un corps, un en-tête, une valeur d'en-tête ou une expression n'est pas un nombre qu'OneUptime enregistre : pour ces filtres et pour **Délai de la requête dépassé**, OneUptime enregistre donc si le filtre a correspondu à chaque vérification, et juge la fenêtre à partir de cet enregistrement avec **Toutes les valeurs** ou **Au moins une valeur**. OneUptime peut aussi le compter avec **Comptage**, **Pourcentage** ou **Changements d'état**. C'est ainsi qu'un moniteur traverse un redémarrage. Une application qui démarre peut répondre `200` avec une page d'attente comme `Application starting...` ; avec **Toutes les valeurs**, un filtre **Corps de la réponse** qui cherche le titre de l'application ne met le moniteur hors ligne qu'une fois que la page d'attente a duré toute la fenêtre. Avec **Vérification précédente**, le filtre correspond à la vérification où il a commencé à correspondre.

Choisissez une fenêtre plus longue que l'intervalle de surveillance, pour qu'elle contienne plusieurs vérifications : un moniteur vérifié toutes les 5 minutes n'a qu'une seule vérification dans une fenêtre de 5 minutes.

**En l'absence de données** décide de ce qui se passe tant que la fenêtre ne peut pas étayer le critère :

| Option | Ce qui se passe | À utiliser pour |
| --- | --- | --- |
| **Ignore** (par défaut) | Le critère ne correspond pas. | Les alertes de seuil ordinaires. |
| **Déclencheur** | Les données manquantes comptent comme le problème. | Les vérifications où le silence est lui-même une panne. |
| **Treat As Zero** | La fenêtre est comparée comme un seul zéro. | Les compteurs où l'absence d'événements signifie vraiment zéro. |

### Exemples de critères

| Objectif | Filtre | Condition | Valeur |
| --- | --- | --- | --- |
| Marquer le site dégradé quand il est lent | **Temps de réponse (en ms)** | **Supérieur à** | `3000` |
| Repérer une page d'erreur servie avec `200` | **Corps de la réponse** | **Ne contient pas** | `Welcome` |
| Vérifier qu'un en-tête de CDN est présent | **En-tête de réponse** | **Contient** | `x-cache` |
| N'accepter que `200` comme sain | **Code de statut de la réponse** | **Égal à** | `200` |

Pour traverser un redémarrage, activez **Évaluer ce critère sur une période donnée** pour le filtre du corps de la réponse et choisissez **Toutes les valeurs** sur 15 minutes.

## Dépannage

:::details Le moniteur est hors ligne, mais le site se charge dans mon navigateur
La sonde a reçu une autre réponse que votre navigateur. La cause racine de l'incident, et **Journaux de surveillance** sur le moniteur, montrent ce que la sonde a vu. Causes fréquentes :

- Un pare-feu ou un filtre anti-robots bloque les sondes. Autorisez les [adresses IP des sondes de OneUptime Cloud](/docs/configuration/ip-addresses). Un filtre anti-bots peut aussi laisser passer les vérifications sur le `User-Agent` qu'elles portent, `OneUptime-Probe/<version>`.
- Le site n'est joignable que sur votre réseau. Utilisez une [sonde personnalisée](/docs/probe/custom-probe) à l'intérieur.
- Le certificat est auto-signé ou émis par une autorité privée. Activez **Autoriser les certificats auto-signés**, ou surveillez le certificat à part avec un [moniteur de certificat SSL](/docs/monitor/ssl-certificate-monitor).
:::

:::details La vérification échoue avec « Remote response exceeded the allowed size. »
La sonde lit au plus 512 Kio d'une réponse, et cette page est plus grande. Pointez le moniteur vers une page plus petite, comme un point de terminaison de santé, ou retirez les filtres **Corps de la réponse** et **Expression JavaScript** pour que la sonde n'ait besoin que des en-têtes.
:::

:::details La vérification échoue avec « Monitor target exceeded 10 redirects. »
L'URL redirige plus de 10 fois, généralement en boucle. Ouvrez l'URL avec `curl -IL` pour voir la chaîne, et pointez le moniteur vers la page où la chaîne devrait se terminer.
:::

:::details La vérification échoue avec un message sur une adresse de réseau privé
L'URL se résout en une adresse privée, et la sonde qui a exécuté la vérification n'est pas autorisée à joindre des adresses privées. Sur une sonde auto-hébergée, activez cela avec `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` : voir [Accès au réseau privé](/docs/self-hosted/private-network-access).
:::

## Étapes suivantes

:::cards
- [Surveillance d'API](/docs/monitor/api-monitor): Appeler un point de terminaison avec une méthode, des en-têtes et un corps.
- [Surveillance de certificat SSL](/docs/monitor/ssl-certificate-monitor): Être prévenu avant que le certificat du site expire.
- [Secrets de surveillance](/docs/monitor/monitor-secrets): Garder les jetons et les clés hors des réglages des moniteurs.
- [Incidents](/docs/incidents/index): Ce qui se passe après que le moniteur en a déclaré un.
:::
