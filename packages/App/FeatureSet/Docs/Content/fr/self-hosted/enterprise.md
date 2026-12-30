# Édition Enterprise

OneUptime est construit à partir d'un seul dépôt et livré en deux éditions :

- **Community Edition** : toute la plateforme de supervision, d'incidents et d'observabilité, y compris l'authentification unique SAML et OpenID Connect, open source sous licence Apache 2.0 et gratuite à auto-héberger, quelle que soit l'échelle.
- **Enterprise Edition** : la Community Edition plus les modules Enterprise du répertoire [`ee/`](https://github.com/OneUptime/oneuptime/tree/main/ee) du dépôt. Ces modules ajoutent le provisionnement SCIM ainsi que des fonctions de gouvernance et d'administration de l'instance. Ils sont publiés sous la [OneUptime Enterprise License](https://github.com/OneUptime/oneuptime/blob/main/ee/LICENSE), et l'usage en production exige une licence Enterprise pour votre nombre d'utilisateurs.

Les deux éditions sont des images de conteneur distinctes. L'image Community ne contient aucun code de `ee/`. OneUptime Cloud exécute l'Enterprise Edition, et dans le cloud c'est votre plan qui décide des fonctions auxquelles vous avez droit.

```mermaid title="Un dépôt, deux images"
flowchart TB
    Core["Tout ce qui est hors de ee/<br/>Licence Apache 2.0"]
    Modules["Les modules de ee/<br/>OneUptime Enterprise License"]
    Community["Image Community<br/>APP_TAG=release"]
    Enterprise["Image Enterprise<br/>APP_TAG=enterprise-release"]
    Core --> Community
    Core --> Enterprise
    Modules --> Enterprise
```

> [!NOTE]
> **L'authentification unique est présente dans chaque édition.** La connexion SAML et OIDC aux projets et aux pages de statut, le SSO global et « Require SSO to sign in » font partie de la Community Edition, et aucun état de licence ne les désactive.

Cette page décrit ce que comprend chaque édition, comment exécuter l'Enterprise Edition, comment fonctionnent les licences et ce qui se passe lorsque vous changez d'édition.

:::cards
- [Comparer les éditions](#ce-que-comprend-chaque-édition): Ce qu'ajoute l'Enterprise Edition.
- [Exécuter l'image Enterprise](#exécuter-lenterprise-edition): Un seul réglage, sur Kubernetes ou Docker Compose.
- [Activer une licence](#licences): En ligne avec une clé, ou hors ligne avec un jeton signé.
- [Quand une licence expire](#quand-une-licence-expire-ou-manque): Ce qui s'arrête, ce qui ne s'arrête jamais, et comment tout revient.
:::

## Ce que comprend chaque édition

| Fonction | Community | Enterprise | OneUptime Cloud |
| --- | --- | --- | --- |
| Supervision, alertes, incidents, astreinte, pages de statut, journaux, métriques, traces, exceptions, tableaux de bord, flux de travail, fonctions d'IA, API et Terraform | Oui | Oui | Tous les plans |
| Connexion par mot de passe, authentification à deux facteurs, équipes, rôles intégrés et clés API | Oui | Oui | Tous les plans |
| [SSO SAML et OpenID Connect](/docs/identity/sso) pour la connexion aux projets | Oui | Oui | Plan Scale et supérieurs |
| SSO SAML et OpenID Connect pour la connexion aux pages de statut privées | Oui | Oui | Plan Scale et supérieurs |
| [SSO et OIDC globaux (à l'échelle de l'instance)](/docs/identity/global-sso) | Oui | Oui | Sans objet |
| [Provisionnement SCIM](/docs/identity/scim) pour les projets et les pages de statut | Non | Oui | Plan Scale et supérieurs |
| Paramètres de conformité d'équipe | Non | Oui | Plan Scale et supérieurs |
| Journaux d'audit | Non | Oui | Plan Enterprise |
| Remplacements de rétention : rétention par type de télémétrie (journaux, traces, métriques, profils, avec des règles par gravité de journal et statut de trace), et rétention par service et par ressource | Non | Oui | Plan Scale et supérieurs |
| Rôles personnalisés : des ensembles d'autorisations que vous nommez une fois et donnez à des équipes et des clés API | Non | Oui | Plan Scale et supérieurs |
| Listes d'autorisation IP pour les pages de statut, les tableaux de bord publics et les formulaires | Non | Oui | Plan Scale et supérieurs |
| Contrôles d'accès des pages de statut : combien de temps les lecteurs d'une page de statut privée restent connectés, et qui peut s'abonner | Non | Oui | Plan Scale et supérieurs |
| Masquer « Powered by OneUptime » sur les pages de statut | Non | Oui | Plan Scale et supérieurs |
| Tableaux de bord **Santé OneUptime** de l'administration : vue d'ensemble de l'instance, files d'attente en arrière-plan, PostgreSQL, Valkey, cluster ClickHouse et ingestion de télémétrie | Non | Oui | Sans objet |
| **Console de requêtes** de l'administration | Non | Oui | Non disponible |
| Alertes de santé PostgreSQL et Valkey (Redis) | Non | Oui | Sans objet |
| [Sauvegardes](/docs/installation/backups) de PostgreSQL et ClickHouse vers un stockage qui vous appartient, selon un planning, avec restauration | Non | Oui | Sans objet |
| [Canaux de notification personnalisés](/docs/self-hosted/custom-notification-channels) : alerter les personnes via votre propre service, comme l'application de votre entreprise | Non | Oui | Sans objet |
| [Durée de session](/docs/self-hosted/session-length) : combien de temps les personnes restent connectées, et combien de temps sans utiliser OneUptime | Non | Oui | Sans objet |
| [Aide et support](/docs/self-hosted/help-and-support) : orientez l'e-mail de support, le chat, les liens d'aide, les retours, les invites d'application mobile et les messages de connexion vers votre propre équipe | Non | Oui | Sans objet |
| Vue de la capacité ClickHouse, alertes de capacité et purge automatique du disque | Oui | Oui | Sans objet |
| Santé OneUptime : ce qui demande votre attention, la capacité avec alertes par e-mail, les notifications de panne et le journal de santé | Oui | Oui | Sans objet |
| État des migrations, paquet de support, journaux de diagnostic, sondes globales, attentes de verrous PostgreSQL, pourquoi les tâches en arrière-plan ont échoué, ce qui a demandé votre attention et quand, et ce qui a changé sur le serveur, dans l'Admin Dashboard | Oui | Oui | Sans objet |
| Gestion de la licence Enterprise, des sièges et des instances | Non | Oui | Sans objet |

L'authentification unique comprend « Require SSO to sign in » pour les projets, les pages de statut privées et toute l'instance, dans les deux éditions.

Chaque édition dispose de la rétention de télémétrie par défaut du projet, dans **Paramètres du projet > Télémétrie & APM > Rétention des données**. Les remplacements de rétention sont ce que l'Enterprise Edition ajoute par-dessus.

Sur OneUptime Cloud, une fonction payante peut toujours être désactivée, quel que soit le plan. Un remplacement de rétention qu'un essai (ou un passage à un plan inférieur) a laissé en place continue de s'appliquer à la nouvelle télémétrie ; en dessous du plan Scale, les pages de rétention l'affichent donc sous la carte de mise à niveau avec un bouton **Supprimer le remplacement**. La suppression fonctionne dans tous les plans ; en définir un à nouveau exige le plan Scale. La télémétrie déjà stockée garde la rétention avec laquelle elle a été stockée. De la même manière, **Paramètres du projet > Sécurité > SSO** affiche l'interrupteur **Exiger le SSO pour la connexion** sous sa carte de mise à niveau tant que le projet exige encore le SSO, afin de pouvoir le désactiver.

Les rôles personnalisés, les listes d'autorisation IP, les contrôles d'accès des pages de statut et une ligne « Powered by OneUptime » masquée fonctionnent de la même manière : ce qu'un essai ou un plan inférieur a laissé en place continue de s'appliquer, et leurs paramètres l'affichent sous la carte de mise à niveau avec un bouton pour le supprimer.

Les lignes « Sans objet » concernent des fonctions d'administration de l'instance. Sur OneUptime Cloud, OneUptime exploite l'instance pour vous.

## Exécuter l'Enterprise Edition

Les deux éditions utilisent la même configuration, les mêmes bases de données et les mêmes données. Changer d'édition change l'image que vous exécutez, et rien d'autre. Aucune migration n'est nécessaire, dans un sens comme dans l'autre.

:::tabs
@tab Kubernetes
Définissez le type d'image dans votre `values.yaml` :

```yaml title="values.yaml"
image:
  type: enterprise-edition
```

Puis mettez à niveau comme d'habitude :

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Le chart récupère alors la variante `enterprise-` de chaque tag d'image, par exemple `oneuptime/app:enterprise-release`, ou `enterprise-<version>` lorsque vous fixez `image.tag`. Définissez `image.type: community-edition` (la valeur par défaut) pour exécuter la Community Edition.
@tab Docker Compose
Définissez `APP_TAG` dans votre `config.env` :

```bash title="config.env"
APP_TAG=enterprise-release
```

Utilisez `enterprise-<version>` pour fixer une version. Puis récupérez les images et redémarrez :

```bash
npm run update
```

Pour revenir à la Community Edition, définissez `APP_TAG=release` **et** `IS_ENTERPRISE_EDITION=false`. Tant que `IS_ENTERPRISE_EDITION=true` est défini, `npm run update` remet `APP_TAG` à `enterprise-release`, et l'image Community refuse de démarrer.
:::

### `IS_ENTERPRISE_EDITION` est obsolète

C'est l'image que vous exécutez qui décide de l'édition. `IS_ENTERPRISE_EDITION` n'active plus les fonctions Enterprise et sera supprimée dans une version future. Vous pouvez la laisser non définie.

Définir `IS_ENTERPRISE_EDITION=true` sur l'image Community n'active **pas** les fonctions Enterprise. L'application **refuse de démarrer** à la place, de sorte qu'une mise à niveau qui aboutit sur l'image Community ne puisse jamais arrêter en silence le provisionnement SCIM (déprovisionnement compris) et la journalisation d'audit. L'erreur vous indique quoi définir : `APP_TAG=enterprise-<version>` pour garder l'Enterprise Edition, ou `IS_ENTERPRISE_EDITION=false` pour exécuter la Community Edition. Avec Helm, cela ne peut pas arriver : le chart déduit la variable de `image.type`.

`ONEUPTIME_EDITION=community` fait fonctionner l'image Enterprise comme la Community Edition. C'est utile pour essayer un passage à l'édition inférieure avant de le faire. L'image Enterprise définit elle-même `ONEUPTIME_EDITION=enterprise` ; ne la remplacez par rien d'autre que `community`.

## Licences

Le fichier [`LICENSE`](https://github.com/OneUptime/oneuptime/blob/main/LICENSE) à la racine du dépôt indique quelle licence couvre quoi : tout ce qui se trouve dans le répertoire `ee/` relève de la [OneUptime Enterprise License](https://github.com/OneUptime/oneuptime/blob/main/ee/LICENSE), les composants tiers gardent les licences sous lesquelles leurs propriétaires les fournissent, et tout le reste relève de la licence Apache 2.0.

Une nouvelle installation de l'Enterprise Edition fonctionne en **essai de 14 jours**, compté à partir du premier démarrage de l'Enterprise Edition par l'installation. L'essai sert à l'évaluation : l'usage en production de l'Enterprise Edition exige un abonnement sous la OneUptime Enterprise License. Activez une licence avant la fin de l'essai : ensuite, SCIM, la journalisation d'audit et les remplacements de rétention s'arrêtent et la configuration Enterprise passe en lecture seule (voir [Quand une licence expire ou manque](#quand-une-licence-expire-ou-manque)). Pour obtenir une licence, contactez [sales@oneuptime.com](mailto:sales@oneuptime.com).

La licence se gère dans **Admin Dashboard > Paramètres > Licence** : c'est là que les administrateurs principaux l'ajoutent, l'actualisent et la remplacent, et personne d'autre ne peut la modifier. Le **libellé d'édition**, dans l'en-tête du tableau de bord admin et dans le pied de page du Dashboard, ne fait qu'afficher la situation : l'état de la licence et, pour les administrateurs principaux, l'utilisation des sièges et un bouton **Gérer la licence** qui mène à cette page.

OneUptime Enterprise acheté sur AWS Marketplace, Microsoft Marketplace ou Google Cloud Marketplace n'a pas besoin de clé de licence : l'abonnement à la place de marché en tient lieu et facture chaque utilisateur à l'heure. Voir [Places de marché cloud](/docs/installation/cloud-marketplaces).

### La page de votre licence

Quand OneUptime émet votre licence, il envoie par e-mail à chacun des contacts de la licence un lien vers la page de la licence. Vous y voyez la licence, ses utilisateurs et les installations qui l'utilisent, vous copiez ou téléchargez la clé de licence, vous créez des jetons de licence hors ligne et vous trouvez les étapes pour appliquer la licence.

Chaque lien est destiné à la personne à qui il a été envoyé et fonctionne pendant 14 jours. Pour en obtenir un nouveau, ouvrez [oneuptime.com/accounts/enterprise-license](https://oneuptime.com/accounts/enterprise-license) et saisissez votre adresse e-mail : un lien n'est envoyé qu'à un contact d'une licence. Pour ajouter ou retirer un contact, écrivez à [sales@oneuptime.com](mailto:sales@oneuptime.com).

Avant l'expiration de la licence, OneUptime écrit à ses contacts et aux administrateurs principaux des installations qui se synchronisent avec elle : des semaines à l'avance, puis 14 jours, 7 jours et 1 jour avant. Si elle expire, ils sont prévenus le jour même, une semaine avant la fin du délai de grâce et à sa fin. Chaque rappel n'est envoyé qu'une fois. Ils sont aussi prévenus, au plus une fois par semaine, quand vos installations comptent plus d'utilisateurs que la licence n'en permet, et quand la licence est renouvelée : une installation activée en ligne reprend le renouvellement d'elle-même, et une installation isolée du réseau a besoin d'un nouveau jeton de licence hors ligne.

### Activation en ligne (clé de licence)

:::steps
1. Connectez-vous en tant qu'administrateur principal et ouvrez **Admin Dashboard > Paramètres > Licence**.
2. Saisissez votre clé de licence et validez-la.
:::

L'installation vérifie la clé auprès de OneUptime et stocke la licence qu'elle reçoit. Elle tient ensuite la licence à jour grâce à une synchronisation quotidienne. Utilisez **Actualiser la licence** sur la même page pour récupérer immédiatement les changements, comme des sièges supplémentaires ou un renouvellement.

L'activation en ligne nécessite un accès HTTPS sortant du serveur OneUptime vers `https://oneuptime.com`. Si le serveur n'atteint Internet qu'à travers un relais, définissez `ENTERPRISE_LICENSE_SERVER_URL` sur l'adresse `https://` du relais. Le relais doit transmettre `/api/enterprise-license/` à oneuptime.com.

### Activation hors ligne (installations isolées du réseau)

Une installation sans route vers Internet peut utiliser un **jeton de licence signé** au lieu d'une clé :

:::steps
1. Connectez-vous en tant qu'administrateur principal, ouvrez **Admin Dashboard > Paramètres > Licence**, passez à l'activation hors ligne et notez l'**ID d'instance**.
2. Créez un jeton de licence hors ligne pour cet ID d'instance sur [la page de votre licence](#la-page-de-votre-licence), ou demandez-en un à OneUptime ([sales@oneuptime.com](mailto:sales@oneuptime.com)).
3. Collez le jeton dans le champ de jeton et activez-le.
:::

L'installation vérifie elle-même le jeton, avec les clés de signature de OneUptime intégrées à votre version. Elle ne contacte jamais OneUptime. Un jeton émis pour un ID d'instance est refusé par toutes les autres installations, et un jeton émis sans ID d'instance (comme celui que reçoit une installation activée en ligne) est refusé aussi. Pour renouveler ou ajouter des sièges, activez un nouveau jeton avant l'expiration de l'actuel.

> [!IMPORTANT]
> **L'activation hors ligne nécessite une version qui fait confiance à la clé de signature des licences de OneUptime.** Si votre version n'inclut pas encore cette clé, l'activation échoue avec « this build does not trust the key that signed this token ». Dans ce cas, activez en ligne, ou passez à une version qui inclut la clé.

### Licences hors ligne déclaratives avec GitOps

Les déploiements isolés (air-gapped) gérés avec ArgoCD, Flux, Sealed Secrets ou External Secrets Operator peuvent fournir de façon déclarative un jeton de licence hors ligne signé, au lieu de le coller dans l'Admin Dashboard. OneUptime vérifie ce jeton avec exactement les mêmes contrôles de signature Ed25519 et d'`instanceId`, lui donne la priorité sur toute licence stockée dans PostgreSQL et désactive les mises à jour manuelles qui entreraient en conflit avec lui dans Paramètres > Licence.

:::tabs
@tab Kubernetes
Créez un Secret qui contient le jeton signé et référencez-le dans votre `values.yaml` :

```bash
kubectl create secret generic oneuptime-offline-license \
  --namespace oneuptime \
  --from-file=token=./oneuptime-enterprise-license.txt
```

```yaml title="values.yaml"
enterpriseLicense:
  offlineToken:
    existingSecret:
      name: oneuptime-offline-license
      key: token
```

Le chart monte le Secret en lecture seule dans les pods d'exécution, sous `/etc/oneuptime/license/token`, et définit `ENTERPRISE_LICENSE_TOKEN_FILE`. OneUptime relit le fichier monté à chaque cycle de rafraîchissement de 60 secondes : mettre à jour le Secret remplace ou renouvelle donc la licence sur chaque réplica, sans interruption de service ni redémarrage de pod.
@tab Docker Compose
Montez le fichier du jeton signé dans le conteneur `app` et définissez `ENTERPRISE_LICENSE_TOKEN_FILE` (recommandé), ou passez le jeton via `ENTERPRISE_LICENSE_TOKEN` dans `config.env` :

```bash title="config.env"
ENTERPRISE_LICENSE_TOKEN_FILE=/run/secrets/oneuptime_license_token
```

Si les deux variables sont définies, `ENTERPRISE_LICENSE_TOKEN_FILE` l'emporte sur `ENTERPRISE_LICENSE_TOKEN`. Si un fichier configuré ne peut pas être lu, ou contient un jeton invalide, expiré ou qui ne correspond pas à l'installation, OneUptime refuse la licence, et n'écrit le jeton brut ni dans les journaux ni dans les réponses HTTP.
:::

### Hors production, basculement après sinistre et décompte des sièges

- Environnements hors production (Dev et Staging) : comme chaque jeton hors ligne est lié cryptographiquement à l'`instanceId` d'une seule installation, demandez un jeton hors ligne dédié pour chaque installation Dev ou Staging isolée du réseau. Les jetons émis avec le claim d'environnement facultatif `non-production` affichent une étiquette hors production dans Paramètres > Licence.
- Basculement après sinistre : l'`instanceId` d'une installation est stocké dans le `GlobalConfig` de PostgreSQL. Restaurer une sauvegarde PostgreSQL sur un cluster de remplacement conserve cet `instanceId` : le jeton hors ligne de production existant reste donc valide dès la fin de la restauration. Une installation de secours tiède (warm standby), avec une base de données PostgreSQL indépendante, a son propre `instanceId` et a besoin de son propre jeton hors ligne tant qu'elle n'est pas promue à partir d'une sauvegarde ou d'un réplica de la production. Voir [Reprise après sinistre](/docs/installation/disaster-recovery#continuité-de-la-licence-enterprise-hors-ligne-lors-dune-reprise-après-sinistre).
- Décompte des sièges : chaque compte utilisateur de OneUptime (`User`) compte comme un siège sous licence. Les lecteurs des pages de statut privées (`StatusPagePrivateUser`) ne sont jamais comptés comme des sièges.

### Ce qu'envoie la synchronisation quotidienne de la licence

Une installation activée en ligne envoie un rapport à OneUptime une fois par jour. Il contient :

- la clé de licence ;
- l'ID d'instance (un identifiant aléatoire généré par l'installation) et le nom d'hôte avec lequel l'installation est configurée (`HOST`) ;
- la version de OneUptime qu'exécute l'installation ;
- le nombre d'utilisateurs de l'installation ;
- un **hachage SHA-256** de l'adresse e-mail de chaque utilisateur, en minuscules. OneUptime utilise ces hachages pour compter comme un seul siège une personne qui a des comptes sur plusieurs de vos installations. Les adresses e-mail en clair des utilisateurs ordinaires ne sont jamais envoyées ;
- les adresses e-mail des **administrateurs principaux** de l'installation, afin que OneUptime puisse vous contacter au sujet des renouvellements et des limites de sièges.

La réponse contient la licence telle que OneUptime la connaît ce jour-là : nom de l'entreprise, date d'expiration, limite de sièges, nombre total d'utilisateurs sur l'ensemble de vos installations, et installations enregistrées pour la licence. Les autres réplicas de l'installation prennent en compte un changement en une minute environ.

Lorsque vous activez ou actualisez la licence, l'installation n'envoie que la clé de licence, l'ID d'instance, le nom d'hôte et la version.

Rien d'autre n'est envoyé. Aucune donnée de supervision, de télémétrie, de journaux ou de configuration ne quitte l'installation. La Community Edition n'envoie rien de tout cela, pas plus qu'une installation activée hors ligne.

### Quand une licence expire ou manque

Chaque fonction Enterprise fonctionne pendant l'essai de 14 jours, et pendant 30 jours après l'expiration d'une licence (le délai de grâce). Le libellé d'édition avertit avant la fin de l'un comme de l'autre. Ensuite, **SCIM, la journalisation d'audit et les remplacements de rétention s'arrêtent** jusqu'à l'activation d'une licence, comme sur la Community Edition, et la configuration Enterprise passe en lecture seule. L'authentification unique n'est pas une fonction Enterprise : la connexion SAML et OIDC, le SSO global et « Require SSO to sign in » fonctionnent de la même façon dans tous les états de licence.

```mermaid title="Comment une licence passe d'un état à l'autre"
stateDiagram-v2
    state "Essai" as Trial
    state "Licence valide" as Valid
    state "Délai de grâce" as Grace
    state "Expirée" as Lapsed
    [*] --> Trial: premier démarrage
    Trial --> Valid: licence activée
    Trial --> Lapsed: fin de l'essai
    Valid --> Grace: la licence expire
    Grace --> Valid: licence renouvelée
    Grace --> Lapsed: fin du délai de grâce
    Lapsed --> Valid: licence activée
```

| État | Ce qui se passe |
| --- | --- |
| **Licence valide** | Chaque fonction Enterprise fonctionne. Aucun nouvel utilisateur ne peut être ajouté au-delà du nombre de sièges sous licence. Les utilisateurs existants ne sont jamais supprimés. |
| **Essai ou délai de grâce** (les 14 premiers jours d'une installation sans licence, ou 30 jours après l'expiration d'une licence), ou une installation qui détient une licence dont l'expiration n'a jamais été enregistrée | Chaque fonction Enterprise fonctionne, et le libellé d'édition affiche un avertissement. Pendant le délai de grâce qui suit une expiration, la limite de sièges s'applique toujours. Une installation qui détient une licence sans expiration enregistrée suit le même essai de 14 jours qu'une installation sans licence, et la limite de sièges n'est pas appliquée, car l'enregistrement de licence qu'elle détient est déjà incomplet. |
| **Après l'essai ou le délai de grâce** (licence expirée, absente ou invalide, ou licence qui n'inclut pas la fonction) | Le provisionnement SCIM, la journalisation d'audit et les remplacements de rétention **s'arrêtent** (voir ci-dessous). La configuration Enterprise passe en **lecture seule** : vous pouvez la consulter et la supprimer, mais pas la créer ni la modifier. Une modification fonctionne toujours, pour que vous puissiez réagir à un incident : remplacer un jeton bearer SCIM. Les pages de paramètres SCIM la proposent alors que tout le reste est en lecture seule : **Réinitialiser le jeton Bearer** sur une configuration SCIM, qui affiche le nouveau jeton une seule fois. Par l'API, envoyez `bearerToken` seul (au moins 32 caractères). La journalisation d'audit ne peut être ni activée ni élargie. Les tableaux de bord Santé OneUptime d'Enterprise et la Console de requêtes sont verrouillés. La limite de sièges n'est plus appliquée. |

Ce qui s'arrête lorsqu'une licence expire :

- **Le provisionnement SCIM s'arrête.** Les requêtes SCIM de votre fournisseur d'identité sont refusées, déprovisionnement compris, et les verrous d'équipe SCIM sont levés, de sorte que les équipes gérées par des groupes push SCIM peuvent être modifiées à la main.
- **La journalisation d'audit cesse d'enregistrer.** Les journaux d'audit déjà enregistrés sont conservés.
- **Les remplacements de rétention cessent de s'appliquer.** La nouvelle télémétrie est conservée pendant la rétention par défaut du projet. La télémétrie déjà stockée garde la rétention avec laquelle elle a été écrite. Vous pouvez toujours effacer un remplacement par l'API, mais pas en définir un.
- **Les pages de statut affichent de nouveau Powered by OneUptime.** Une page qui masque la ligne l'affiche jusqu'à ce qu'une licence soit activée. Le paramètre est conservé.
- **Les sauvegardes planifiées et les exercices de restauration s'arrêtent.** Aucune nouvelle sauvegarde n'est effectuée. Les sauvegardes déjà effectuées restent à leur destination, et vous pouvez toujours les restaurer et les supprimer.
- **Les canaux personnalisés s'arrêtent.** Aucune alerte ni notification n'est envoyée à un canal personnalisé, et aucun n'est proposé dans les règles d'astreinte. Les canaux et les règles qui les utilisent sont conservés, et vous pouvez toujours supprimer un canal.
- **Les alertes de santé PostgreSQL et Valkey s'arrêtent.** Elles ne sont plus envoyées par e-mail aux administrateurs principaux. Les tableaux de bord Santé OneUptime d'Enterprise et la Console de requêtes sont verrouillés.
- **Aide et support revient aux valeurs par défaut de OneUptime.** Chaque lien et message affiche la valeur par défaut de OneUptime jusqu'à l'activation d'une licence. Vos paramètres enregistrés sont conservés.

Ce qui ne s'arrête **pas** :

- **L'authentification unique.** La connexion SAML et OIDC aux projets, aux pages de statut privées, à toute l'instance (SSO global) et aux applications mobiles, ainsi que « Require SSO to sign in », font partie de chaque édition. Une licence expirée n'y change rien, et la configuration de l'authentification unique reste modifiable.
- **La supervision de base n'est jamais affectée** : moniteurs, alertes, incidents, astreinte, pages de statut et télémétrie continuent tous de fonctionner. Les alertes sont toujours envoyées par e-mail, SMS, appel, notification push et chat.
- **Les administrateurs principaux peuvent toujours se connecter avec leur mot de passe.**
- **Les rôles personnalisés, les listes d'autorisation IP et les contrôles d'accès des pages de statut continuent de s'appliquer.** Vous pouvez les supprimer, mais pas les créer ni les modifier.
- **Les durées de session continuent de s'appliquer.** Vous pouvez les supprimer, mais pas les définir ni les modifier.
- **Rien n'est supprimé.** La configuration SCIM, les journaux d'audit et les remplacements de rétention restent tels quels.

**Tout reprend dès qu'une licence est activée**, sans redémarrage : le provisionnement SCIM, la journalisation d'audit et les remplacements de rétention reviennent avec la configuration que vous avez. OneUptime ne les désactive que lorsqu'il sait que la licence a expiré. Tant qu'il ne peut pas lire l'état de la licence, par exemple un instant pendant le démarrage du serveur, SCIM, la journalisation d'audit et les remplacements de rétention restent actifs.

> [!WARNING]
> **Si votre fournisseur d'identité déprovisionne des utilisateurs par SCIM, activez une licence avant la fin de l'essai ou du délai de grâce.** Après cela, SCIM ne déprovisionne plus les personnes que vous retirez chez votre fournisseur d'identité : leurs comptes OneUptime restent, et à moins que « Require SSO to sign in » ne s'applique à elles, quiconque peut encore accéder à la boîte de réception d'un tel compte peut définir un mot de passe et se connecter. Si vous laissez la licence expirer, supprimez vous-même ces utilisateurs dans OneUptime.

## Passer d'Enterprise à Community

Votre configuration reste dans la base de données. Revenir à l'image Enterprise rétablit tout comme avant, tant que l'installation a une licence valide ou se trouve encore dans son essai ou son délai de grâce. L'authentification unique ne change pas : la connexion SAML et OIDC, le SSO global et « Require SSO to sign in » fonctionnent de la même façon sur les deux images. Sur l'image Community :

- **SCIM s'arrête.** Ses endpoints de provisionnement n'existent plus, donc les appels SCIM pilotés par l'IdP échouent. Cela inclut le déprovisionnement SCIM.
- **Les verrous d'équipe SCIM sont levés**, de sorte que les équipes qui étaient gérées par des groupes push SCIM peuvent être modifiées à la main. Au démarrage, le serveur journalise les projets dont les verrous d'équipe SCIM ont été levés.
- **La journalisation d'audit s'arrête.** Les journaux d'audit déjà enregistrés sont conservés, mais les pages des journaux d'audit affichent une invitation à passer à un plan supérieur.
- **Les remplacements de rétention cessent de s'appliquer.** La nouvelle télémétrie est conservée pendant la rétention par défaut du projet, et les cartes de rétention de **Paramètres du projet > Télémétrie & APM > Rétention des données** et de la page de paramètres de chaque service et de chaque ressource affichent une invitation à passer à un plan supérieur. Les remplacements restent dans la base de données et s'appliquent de nouveau lorsque vous revenez en arrière.
- **Les pages de statut affichent de nouveau Powered by OneUptime.** Le paramètre reste dans la base de données et masque de nouveau la ligne lorsque vous revenez en arrière.
- **Les rôles personnalisés, les listes d'autorisation IP et les contrôles d'accès des pages de statut continuent de s'appliquer.** Leurs paramètres affichent une invitation à passer à un plan supérieur, avec ce qui est encore en place et un bouton pour le supprimer.
- **Les durées de session cessent de s'appliquer.** Chaque connexion dure comme dans la Community Edition. Les durées restent dans la base de données et s'appliquent de nouveau quand vous revenez en arrière.
- **Aide et support revient aux valeurs par défaut de OneUptime.** Vos paramètres enregistrés restent dans la base de données et s'appliquent de nouveau lorsque vous revenez en arrière.
- **Les pages de paramètres Enterprise affichent une invitation à passer à un plan supérieur.** Par l'API, vous pouvez toujours lire et supprimer la configuration Enterprise et réinitialiser un jeton bearer SCIM, mais rien créer ni modifier d'autre. La journalisation d'audit ne peut pas être activée.
- **Les tableaux de bord Santé OneUptime d'Enterprise, la Console de requêtes et les alertes de santé PostgreSQL et Valkey s'arrêtent.** La surveillance de la capacité et la purge ClickHouse, l'état des migrations et le bundle de support continuent de fonctionner.

> [!CAUTION]
> **Avant de passer à l'image Community une installation dont le fournisseur d'identité déprovisionne des utilisateurs par SCIM, vérifiez qui a accès.** Sans SCIM, les personnes que vous retirez chez votre fournisseur d'identité gardent leurs comptes OneUptime, et à moins que « Require SSO to sign in » ne s'applique à elles, quiconque peut encore accéder à la boîte de réception d'un tel compte peut définir un mot de passe et se connecter. Supprimez d'abord ces utilisateurs.

## Dépannage

:::details L'application refuse de démarrer après une mise à niveau
`IS_ENTERPRISE_EDITION=true` est défini sur l'image Community. Définissez `APP_TAG=enterprise-<version>` pour garder l'Enterprise Edition, ou `IS_ENTERPRISE_EDITION=false` pour exécuter la Community Edition, puis relancez `npm run update`.
:::

:::details L'activation hors ligne échoue avec « this build does not trust the key that signed this token »
Votre version a été construite avant de faire confiance à la clé de signature des licences de OneUptime. Activez en ligne, ou passez à une version qui inclut la clé.
:::

:::details Les requêtes SCIM de votre fournisseur d'identité sont refusées
Sur l'image Enterprise, la licence a expiré : activez-en une, et le provisionnement reprend sans redémarrage. Sur l'image Community, les endpoints SCIM n'existent pas du tout.
:::

## Étapes suivantes

:::cards
- [Mise à niveau](/docs/installation/upgrading): Passer à une nouvelle version, et d'une image d'édition à l'autre.
- [SSO](/docs/identity/sso): L'authentification unique, dans chaque édition.
- [SSO global](/docs/identity/global-sso): Un seul fournisseur d'identité pour toute l'instance.
- [SCIM](/docs/identity/scim): Provisionner les utilisateurs et les équipes depuis votre fournisseur d'identité.
:::
