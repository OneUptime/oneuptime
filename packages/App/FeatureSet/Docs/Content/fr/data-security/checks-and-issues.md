# Contrôles et problèmes de Sécurité des données

Sécurité des données exécute 35 contrôles sur chaque magasin de données, en neuf groupes. Un contrôle lit ce que l'on sait d'un magasin de données - sa configuration, ce qui y a été trouvé, qui peut y accéder, où il se trouve - et réussit, échoue ou ne peut pas trancher. Un contrôle en échec ouvre un problème sur ce magasin de données, et le problème se ferme de lui-même dès que le contrôle réussit. Cette page liste chaque contrôle, la façon dont la gravité et le score de risque d'un problème sont calculés, et ce qu'il advient d'un problème au cours de sa vie. Événements de sécurité, Flux réseau et Coffre d'adresses de sécurité appartiennent à OneUptime, qui les conserve pour votre sécurité : déclarés, jamais analysés ni contrôlés (voir [Magasins de données que OneUptime conserve pour votre sécurité](/docs/data-security/compliance#magasins-de-données-que-oneuptime-conserve-pour-votre-sécurité)).

:::cards
- [Comment un contrôle décide](#comment-un-contrôle-décide): Réussit, échoue ou ne peut pas trancher, et la gravité d'un échec.
- [Chaque contrôle](#chaque-contrôle): Les 35, avec ce que chacun contrôle et comment corriger.
- [Score de risque](#score-de-risque): Comment les problèmes sont ordonnés au sein d'une même gravité.
- [Ce qu'il advient d'un problème](#ce-quil-advient-dun-problème): Ouvert, résolu, accepté, pas un problème, comment chacun a été résolu, et les correctifs suivis jusqu'en production.
- [L'analyse d'OneUptime AI](#lanalyse-doneuptime-ai): Si un problème est réel, ce qu'il met en danger, ce que la correction casserait et le chemin le plus court vers la correction.
- [Corriger d'ici](#corriger-dici): Fermer une exposition, ou activer une protection manquante, en un clic.
- [Problèmes d'une même cause](#problèmes-dune-même-cause): Les problèmes qu'une même erreur a causés, regroupés, et leur cause corrigée une seule fois.
:::

## Comment un contrôle décide

Chaque contrôle lit des faits sur un magasin de données et répond de l'une de quatre façons :

| Réponse | Ce que cela signifie | Ce qu'il advient du problème |
| --- | --- | --- |
| Réussit | Le contrôle ne trouve rien d'anormal. | Un problème ouvert ou accepté est résolu. |
| Échoue | Le contrôle trouve le problème, et dit en une phrase ce qu'il a vu : la preuve du problème. | Un problème s'ouvre, ou celui qui est ouvert est mis à jour. |
| Ne peut pas trancher | Un fait n'a pas pu être lu : une autorisation que le rôle n'a pas, un appel qui a échoué. | Rien ne change : un problème ouvert reste ouvert, car personne ne peut conclure qu'un problème est corrigé quand OneUptime n'a pas pu regarder. |
| Ne s'applique pas | Le type du magasin de données n'a pas ce paramètre. | Un problème ouvert est résolu. |

Un fait qu'on ne peut pas connaître depuis l'endroit où il a été lu n'est pas deviné non plus : si Internet atteint un magasin de données interrogé depuis votre réseau, ou si l'utilisateur anonyme d'un cluster peut écrire, ce que seule une écriture dirait. Son contrôle ne peut pas le déterminer, et cette ligne de la **Configuration** du magasin de données indique **Impossible à vérifier**.

### La gravité suit les données

Le même problème compte davantage sur des données plus sensibles. Chaque contrôle donne une gravité pour chaque niveau de sensibilité, et un problème prend celle de son magasin de données : un bucket public de numéros de carte est Critique, un bucket public d'images de site web seulement Faible. Un tiret signifie aucun problème. La sensibilité d'un magasin de données vient de ses détections (voir [Types de données sensibles](/docs/data-security/data-types#sensibilité)), donc les échantillons de contenu rendent les gravités justes.

Quelques contrôles fixent plutôt la gravité d'après ce qu'ils ont vu. **Des secrets y sont stockés** est Élevé sur n'importe quel magasin de données, et Critique sur un magasin de données public ou partagé avec d'autres comptes.

## Chaque contrôle

La gravité est donnée pour les données de niveau Restreint, Confidentiel, Interne et Public, dans cet ordre. La page de chaque problème montre la correction complète pour son propre magasin de données - les étapes dans la console, la commande CLI et, quand il y en a une adaptée, le Terraform - avec le nom et la région du magasin de données déjà remplis.

### Exposition

| Contrôle | S'exécute sur | Ce qu'il contrôle | Gravité | Comment corriger |
| --- | --- | --- | --- | --- |
| N'importe qui sur Internet peut le lire (`public-read`) | Stockage d'objets, Entrepôt de données, Recherche | La stratégie, l'ACL ou les liaisons IAM du magasin de données permettent à n'importe qui de lire ses données sans se connecter. | Critique / Critique / Élevé / Faible | Retirez chaque autorisation accordée aux principaux anonymes ou à tous les utilisateurs authentifiés. Les fichiers qui doivent être publics ont leur place dans un magasin de données marqué **Public par conception** qui ne contient rien d'autre. |
| N'importe qui sur Internet peut le modifier (`public-write`) | Stockage d'objets, Entrepôt de données, Recherche | La stratégie, l'ACL ou les liaisons IAM du magasin de données permettent à n'importe qui d'écrire ou de supprimer ses données. | Critique / Critique / Critique / Élevé | Retirez chaque autorisation d'écriture ou de suppression accordée aux principaux anonymes ou à tous les utilisateurs authentifiés. |
| L'accès public n'est pas bloqué (`public-access-not-blocked`) | AWS S3 Bucket | S3 Block Public Access n'est pas entièrement activé pour le bucket ou son compte, donc une seule modification de stratégie peut le rendre public. | Élevé / Moyen / Faible / — | Activez les quatre paramètres Block Public Access du bucket. |
| La base de données accepte des connexions depuis Internet (`internet-reachable`) | Base de données, Entrepôt de données, Recherche, Cache | La base de données a un point de terminaison public ou l'accès réseau public activé. | Élevé / Élevé / Moyen / Faible | Désactivez le point de terminaison public, et accédez à la base de données via un réseau privé ou un bastion. |
| Son pare-feu laisse entrer toutes les adresses (`open-to-all-addresses`) | Base de données, Entrepôt de données, Recherche, Cache | Une règle de pare-feu ou un réseau autorisé permet 0.0.0.0/0 ou toute la plage d'adresses. | Critique / Critique / Élevé / Moyen | Remplacez la règle qui autorise tout par les adresses ou les réseaux qui ont besoin d'accès. |
| Un instantané peut en être restauré par n'importe qui (`snapshot-public`) | Base de données, Instantané | Un instantané de base de données est partagé publiquement, donc n'importe quel compte cloud peut en restaurer une copie complète. | Critique / Critique / Critique / Élevé | Rendez l'instantané privé. |
| Un instantané en est partagé avec d'autres comptes (`snapshot-shared-externally`) | Base de données, Instantané | Un instantané de base de données est partagé avec des comptes extérieurs à vos comptes connectés. | Élevé / Élevé / Moyen / Faible | Cessez de partager l'instantané avec les comptes qui ne devraient pas l'avoir. |
| Des comptes extérieurs à votre organisation peuvent y accéder (`shared-with-external-accounts`) | Tous les magasins de données sauf la télémétrie | La stratégie du magasin de données accorde l'accès à des comptes, locataires ou projets qui ne sont pas connectés à OneUptime. | Élevé / Élevé / Moyen / Faible | Examinez chaque principal extérieur, et retirez ceux qui n'ont pas besoin d'accès. |
| Quiconque y accède peut le lire sans identifiants (`readable-without-credentials`) | Recherche | Il a répondu à OneUptime sans identifiants : quiconque peut atteindre son adresse peut lire ses données, et les modifier s'il n'a aucun contrôle d'accès. | Critique / Élevé / Moyen / Faible | Activez la sécurité du cluster, retirez tout rôle à son utilisateur anonyme, et donnez à chaque application son propre utilisateur en lecture seule. Un cluster qui accepte des écritures sans identifiants est Critique sur des données Restreint et Confidentiel, et Élevé sur toutes les autres. |

### Chiffrement

| Contrôle | S'exécute sur | Ce qu'il contrôle | Gravité | Comment corriger |
| --- | --- | --- | --- | --- |
| Ses données ne sont pas chiffrées au repos (`not-encrypted-at-rest`) | Tous les magasins de données sauf la télémétrie | Le chiffrement du stockage est désactivé. | Élevé / Moyen / Faible / — | Activez le chiffrement au repos. Une instance RDS ne peut pas être chiffrée sur place : restaurez une copie chiffrée de son instantané. |
| Les données de niveau Restreint ne sont pas sous votre propre clé (`no-customer-managed-key`) | Tous les magasins de données sauf la télémétrie | Le magasin de données contient des données de niveau Restreint mais est chiffré avec la clé par défaut du fournisseur, et non avec une clé gérée par le client. | Moyen / — / — / — | Chiffrez le magasin de données avec une clé que vous gérez dans votre service de clés. |
| Les connexions non chiffrées sont autorisées (`encryption-in-transit-not-enforced`) | Tous les magasins de données sauf la télémétrie | Le magasin de données accepte des connexions qui n'utilisent pas TLS. | Élevé / Moyen / Faible / — | Exigez TLS pour chaque connexion. Sur S3, refusez chaque requête où `aws:SecureTransport` vaut false. |
| Il accepte un TLS antérieur à 1.2 (`weak-tls`) | Tous les magasins de données sauf la télémétrie | La version minimale de TLS est 1.0 ou 1.1. | Moyen / Moyen / Faible / — | Réglez la version minimale de TLS sur 1.2 ou ultérieure. |

### Récupération

| Contrôle | S'exécute sur | Ce qu'il contrôle | Gravité | Comment corriger |
| --- | --- | --- | --- | --- |
| Il n'a pas de sauvegardes, ou les conserve moins de 7 jours (`no-backups`) | Base de données, Entrepôt de données | Les sauvegardes automatiques sont désactivées, ou conservées moins de 7 jours. | Élevé / Moyen / Faible / — | Activez les sauvegardes automatiques, et conservez-les au moins 7 jours. |
| La restauration à un instant donné est désactivée (`no-point-in-time-recovery`) | AWS DynamoDB Table, Azure Cosmos DB Account | La table ou la base de données ne peut pas être restaurée à un moment antérieur à une erreur. | Moyen / Faible / — / — | Activez la restauration à un instant donné. |
| Il peut être supprimé en une seule étape (`deletion-protection-off`) | Base de données, Entrepôt de données | La protection contre la suppression est désactivée. | Moyen / Faible / — / — | Activez la protection contre la suppression. |
| Les fichiers supprimés ou écrasés ne peuvent pas être récupérés (`deleted-data-not-recoverable`) | Stockage d'objets | Le versioning et la suppression réversible sont tous deux désactivés. | Moyen / Faible / — / — | Activez le versioning ou la suppression réversible. |

### Visibilité

| Contrôle | S'exécute sur | Ce qu'il contrôle | Gravité | Comment corriger |
| --- | --- | --- | --- | --- |
| Personne ne saurait qui l'a lu (`access-not-logged`) | Tous les magasins de données sauf la télémétrie | Les lectures du magasin de données ne sont pas journalisées : aucun journal d'accès, aucun journal d'audit d'accès aux données. | Élevé / Moyen / Faible / — | Activez la journalisation des accès ou l'audit des lectures : journaux d'accès serveur S3 ou événements de données CloudTrail, journaux de diagnostic StorageRead Azure, journaux d'audit Data Access de Cloud Storage. |

### Accès

| Contrôle | S'exécute sur | Ce qu'il contrôle | Gravité | Comment corriger |
| --- | --- | --- | --- | --- |
| N'importe qui ayant la clé du compte peut tout lire (`shared-key-access`) | Azure Storage Account | Le compte de stockage autorise l'accès par clé partagée, qui contourne Microsoft Entra ID et ne laisse aucune piste d'audit par personne. | Moyen / Faible / — / — | Faites passer les applications à Microsoft Entra ID, puis désactivez l'accès par clé du compte de stockage. |
| Les objets peuvent porter leurs propres règles d'accès (`object-acls-enabled`) | AWS S3 Bucket, Google Cloud Storage Bucket | Les ACL d'objet sont activées, donc un objet peut être rendu public alors que le bucket semble privé. | Faible / Faible / — / — | Sur S3, réglez Object Ownership sur Bucket owner enforced. Sur Cloud Storage, activez l'accès uniforme au niveau du bucket. |
| Plus de 25 identités peuvent lire des données de niveau Restreint (`many-readers`) | Tous les magasins de données sauf la télémétrie | Plus d'identités que la plupart des équipes ne peuvent en examiner ont un accès en lecture au magasin de données. | Moyen / — / — / — | Ouvrez la page **Qui peut y accéder** du magasin de données, et retirez les accès inutilisés ou plus larges que nécessaire. |
| Des identités inutilisées depuis 90 jours peuvent encore y accéder (`unused-access`) | Tous les magasins de données sauf la télémétrie | Des rôles et des utilisateurs qui n'ont pas été utilisés depuis 90 jours ont encore accès aux données sensibles du magasin de données. | Moyen / Faible / — / — | Ouvrez la page **Qui peut y accéder** du magasin de données, où ils sont marqués **Non utilisée depuis 90 jours**, et retirez l'accès dont chacun n'a plus besoin. |

### Hygiène des données

| Contrôle | S'exécute sur | Ce qu'il contrôle | Gravité | Comment corriger |
| --- | --- | --- | --- | --- |
| Des secrets y sont stockés (`secrets-stored`) | Tous les magasins de données sauf la télémétrie | Des mots de passe, clés API, jetons ou clés privées ont été trouvés dans les données du magasin de données. | Élevé / Élevé / Élevé / Élevé | Renouvelez chaque secret trouvé, comme s'il avait fuité. Déplacez les secrets dans un gestionnaire de secrets et supprimez-les du magasin de données. |
| Des codes de sécurité de carte sont stockés (`card-security-codes-stored`) | Tous les magasins de données sauf la télémétrie | Des codes CVV ou CVC ont été trouvés. PCI DSS interdit de les conserver après l'autorisation d'un paiement, chiffrés ou non. | Critique / Critique / Critique / Critique | Arrêtez le code qui les écrit, supprimez les codes stockés, et vérifiez qu'il n'en reste aucun dans les sauvegardes. |
| Des numéros de carte sont stockés sous forme lisible (`card-numbers-readable`) | Tous les magasins de données sauf la télémétrie | Des numéros de carte complets ont été trouvés sous forme lisible. PCI DSS exige qu'ils soient illisibles partout où ils sont stockés. | Élevé / Élevé / Élevé / Élevé | Tokenisez les numéros de carte avec votre prestataire de paiement, ou chiffrez-les au niveau du champ, et supprimez les copies lisibles. |
| Les mots de passe sont stockés en clair (`plaintext-passwords`) | Tous les magasins de données sauf la télémétrie | Un champ de mot de passe contient des valeurs qui ne sont pas des hachages de mot de passe (bcrypt, argon2, scrypt ou PBKDF2). | Critique / Critique / Critique / Critique | Hachez les mots de passe avec bcrypt, scrypt ou argon2, migrez ceux qui sont stockés, et faites réinitialiser son mot de passe à chaque compte. |
| Des données de production ont été copiées dans un magasin de données hors production (`production-data-in-non-production`) | Tous les magasins de données sauf la télémétrie | Des valeurs trouvées dans un magasin de données de production ont aussi été trouvées ici, dans un magasin de données de développement, de test ou de préproduction. | Élevé / Moyen / — / — | Remplacez la copie par des données masquées ou synthétiques, et supprimez les données réelles du magasin de données hors production. |
| Des données sensibles que personne n'a utilisées depuis 90 jours (`stale-sensitive-data`) | Tous les magasins de données sauf la télémétrie | Le magasin de données contient des données sensibles, et aucun service n'a été vu l'utiliser depuis 90 jours. | Moyen / Faible / — / — | Confirmez que les données ne sont plus nécessaires, puis archivez-les avec une date de conservation, ou supprimez-les. |
| Une nouvelle colonne contient des données personnelles (`new-personal-data-column`) | Tous les magasins de données sauf la télémétrie | Une colonne ajoutée au cours des 14 derniers jours a un nom qui indique qu'elle contient des données personnelles. | Élevé / Élevé / Moyen / Moyen | Confirmez que la colonne doit contenir ces données, et consignez pourquoi. Si ce n'est pas le cas, supprimez-la ou cessez d'y écrire. |
| Ce magasin de données sensible n'a pas de propriétaire (`no-owner`) | Tous les magasins de données | Le magasin de données contient des données sensibles et n'a pas de propriétaire. | Moyen / Faible / — / — | Ajoutez un propriétaire sur la page **Propriétaires** du magasin de données, ou une règle de propriétaire qui correspond à ses étiquettes. |

Les traces de vos services disent si un magasin de données sert encore : le dernier appel vers lui qu'elles montrent est la **Dernière activité** dans la **Vue d'ensemble** du magasin de données. `stale-sensitive-data` ne peut pas trancher pour un magasin de données qu'aucun service n'a jamais été vu appeler, ni pour aucun magasin de données quand vos traces n'ont montré aucun appel à une base de données ou à un hôte extérieur depuis une semaine.

### Télémétrie

| Contrôle | S'exécute sur | Ce qu'il contrôle | Gravité | Comment corriger |
| --- | --- | --- | --- | --- |
| Des données sensibles atteignent votre télémétrie (`sensitive-data-in-telemetry`) | Télémétrie | Des journaux, traces, métriques, exceptions, relectures ou conversations IA transportent des données sensibles qu'aucune règle ne masque à l'ingestion. | Élevé / Moyen / Faible / — | Appuyez sur **Nettoyer** sur chaque détection pour masquer les données à l'ingestion, puis corrigez le code qui les écrit. |
| Des secrets atteignent votre télémétrie (`secrets-in-telemetry`) | Télémétrie | Des mots de passe, clés API ou jetons apparaissent dans des journaux, traces, métriques, exceptions ou conversations IA. | Critique / Critique / Critique / Critique | Renouvelez d'abord le secret, puis appuyez sur **Nettoyer** et corrigez le code qui l'écrit. |

### Résidence

| Contrôle | S'exécute sur | Ce qu'il contrôle | Gravité | Comment corriger |
| --- | --- | --- | --- | --- |
| Des données sont stockées hors des régions où elles peuvent résider (`residency-violation`) | Tous les magasins de données sauf la télémétrie | La région du magasin de données, ou une région vers laquelle ses données sont répliquées, enfreint une règle de résidence. | Élevé / Élevé / Moyen / — | Déplacez les données vers une région autorisée, ou cessez de les copier vers l'autre. Si le transfert est légal, acceptez le problème et consignez pourquoi. |

### IA

| Contrôle | S'exécute sur | Ce qu'il contrôle | Gravité | Comment corriger |
| --- | --- | --- | --- | --- |
| Des données sensibles sont envoyées à un fournisseur d'IA (`sensitive-data-to-ai`) | Conversations IA | Les conversations IA enregistrées dans OneUptime transmettent des données sensibles à un fournisseur de modèles. | Critique / Élevé / Faible / — | Masquez les valeurs sensibles avant l'envoi des prompts, ou envoyez ces appels à un modèle que vous hébergez. |
| Des données de niveau Restreint sont dans un magasin de données utilisé pour l'IA (`sensitive-data-in-ai-store`) | Tous les magasins de données sauf la télémétrie | Un magasin de données étiqueté comme données d'entraînement ou de récupération pour l'IA contient des données de niveau Restreint. | Élevé / Moyen / — / — | Retirez ou masquez les données de niveau Restreint avant qu'elles ne servent à entraîner ou à ancrer un modèle. |

## Score de risque

La gravité dit à quel point un problème est grave. Le score de risque, de 0 à 100, ordonne les problèmes d'une même gravité, d'après ce qui aggrave un même problème :

```text
risk = severity + 10 × exposure + 6 × volume + 5 × activity + 4 × production, at most 100
```

| Facteur | Points |
| --- | --- |
| Gravité | 75 pour Critique, 50 pour Élevé, 25 pour Moyen, 0 pour Faible |
| Exposition | 10 pour Public, 8 pour Autres comptes, 6 pour Accessible depuis Internet, 3 pour Inconnu, Pas encore vérifié ou Impossible à vérifier, 0 pour Privé |
| Volume | Jusqu'à 6, selon le nombre estimé d'enregistrements sensibles du magasin de données sur une échelle logarithmique : 1 pour 10 enregistrements, 3 pour 1 000, 5 pour un million, 6 pour dix millions ou plus |
| Activité | 5 quand Opérations de sécurité a relevé des détections sur le magasin de données au cours de la dernière semaine |
| Production | 4 pour un magasin de données en production |

Les suppléments ajoutent au plus 25 points, donc un problème n'obtient jamais un score inférieur à celui d'un problème de gravité moindre. Un bucket public de production contenant un million d'enregistrements de données de niveau Restreint obtient 75 + 10 + 5 + 4 = 94 pour un problème Critique. Chaque problème liste les facteurs qui ont augmenté son score, avec leurs points, et le magasin de données affiche le score de son pire problème ouvert.

L'environnement d'un magasin de données - Production, Staging, Development, Test ou Inconnu - vient de ses étiquettes (`env`, `environment`, `stage`, `tier` et similaires) ou, à défaut, des mots de son nom, comme `prod`, `staging`, `dev` ou `qa`. Réglez-le sur le magasin de données quand ni les unes ni les autres ne l'indiquent.

## Ce qu'il advient d'un problème

```mermaid title="La vie d'un problème"
stateDiagram-v2
    state "Ouvert" as Open
    state "Accepté" as Accepted
    state "Résolu" as Resolved
    state "Pas un problème" as NotAnIssue
    [*] --> Open: Un contrôle échoue
    Open --> Resolved: Le contrôle<br/>réussit
    Open --> Accepted: Quelqu'un<br/>accepte le risque
    Open --> NotAnIssue: Quelqu'un dit que<br/>ce n'en est pas un
    Accepted --> Open: L'acceptation<br/>expire
    Accepted --> Resolved: Le contrôle<br/>réussit
    Resolved --> Open: Le contrôle<br/>échoue de nouveau
```

OneUptime ouvre, met à jour et résout les problèmes au fil de l'exécution des contrôles. Ce qu'une personne fait d'un problème, c'est décider de la suite :

| Statut | Comment il y arrive | Ce qui suit |
| --- | --- | --- |
| **Ouvert** | Son contrôle échoue actuellement sur le magasin de données. | Il compte dans la Vue d'ensemble, dans le résumé du magasin de données et dans la conformité, jusqu'à ce que le contrôle réussisse. |
| **Résolu** | Son contrôle a réussi lors d'une exécution ultérieure, ne s'applique plus ou a été désactivé, ou son magasin de données a été archivé. Une personne peut aussi choisir **Marquer comme résolu** : le magasin de données est aussitôt contrôlé à nouveau. | Il indique comment il a été résolu (voir ci-dessous). Il s'ouvre à nouveau si le contrôle échoue de nouveau, et le problème compte combien de fois il a été rouvert. |
| **Accepté** | Une personne a choisi **Accepter le risque**, avec un **Motif** et une date dans **Accepté jusqu'au**, au plus un an plus tard. | Il reste fermé jusqu'à cette date, puis s'ouvre à nouveau si le contrôle échoue toujours. Acceptez-le alors de nouveau si le motif tient toujours. |
| **Pas un problème** | Une personne a choisi **Pas un problème** et a dit pourquoi dans **Motif** : la détection était erronée. | Il reste fermé, même tant que le contrôle échoue, et conserve le motif. **Rouvrir** le remet à Ouvert. |

Les Membres de la sécurité, Administrateurs de la sécurité, Administrateurs du projet et Propriétaires du projet peuvent changer le statut d'un problème, et l'**Attribuer** à une personne ou à une équipe. Chaque modification est écrite dans la **Chronologie** du problème : quand il s'est ouvert, chaque changement de gravité, chaque changement de statut et qui l'a fait, les nouveaux contrôles demandés, et ce qu'ont fait les intégrations.

Un problème qui s'ouvre à nouveau garde son historique. Les risques acceptés sont réexaminés chaque jour, donc une acceptation expire à temps même quand rien n'a été analysé.

### Comment il a été résolu

Un problème résolu indique comment il l'a été, en haut de sa page et dans la liste des problèmes, qui peut être filtrée selon ce critère sous **Résolution** :

| Résolution | Ce que cela signifie |
| --- | --- |
| **Corrigé dans le code** | La pull request d'un correctif de code a été livrée, et la nouvelle version du service n'écrit plus les données. Le problème indique laquelle, « Corrigé dans la pull request #482, déployé dans la version 2.4.1, vérifié », et quand. |
| **Corrigé dans le code d'infrastructure** | Une pull request vers le Terraform, le CloudFormation ou le Bicep qui déclare le magasin de données a été fusionnée, et le magasin a réussi son contrôle une fois la modification appliquée. |
| **Corrigé depuis ici** | Une action de réponse ([Corriger d'ici](#corriger-dici)) a modifié le magasin de données, et son contrôle a réussi ensuite. |
| **Confiné à l'ingestion** | Chaque détection d'un problème de télémétrie est masquée par une règle de nettoyage avant d'être stockée. Ce n'est pas une correction : le code écrit toujours les données, sur stdout et partout ailleurs où le service envoie sa télémétrie. Le problème le signale en orange, avec ce que la règle a modifié au cours de la dernière semaine, et propose **Corriger le code**. |
| **Contrôle réussi** | Son contrôle réussit sans aucune modification de la part d'OneUptime. |
| **Résolu par une personne** | Quelqu'un a choisi **Marquer comme résolu**. Le magasin de données est aussitôt contrôlé à nouveau, et le problème s'ouvre à nouveau si son contrôle échoue toujours. |
| **Plus contrôlé** | Son contrôle a été désactivé, ou ne s'applique plus au magasin de données. |
| **Magasin de données archivé** | Son magasin de données a disparu de sa source. |

La Vue d'ensemble compte les problèmes corrigés à la source séparément des fuites seulement confinées à l'ingestion, et **Dans votre télémétrie** garde une détection confinée visible, marquée **Nettoyé**, jusqu'à ce que le code cesse de l'écrire.

### Correctifs suivis jusqu'en production

Une pull request qu'OneUptime AI a ouverte pour un problème (**Corriger avec l'IA**, ou une seule pull request pour un [groupe de problèmes](#problèmes-dune-même-cause)) n'a encore rien corrigé quand elle est fusionnée. OneUptime la suit jusqu'à ce que la production le prouve :

- **Une fuite dans le code.** OneUptime attend un déploiement enregistré du service qui contient la fusion, puis surveille sa nouvelle version. Là où une règle de nettoyage masque les données, la règle ne doit modifier aucune valeur dans cette version ; là où aucune règle ne le fait, aucun enregistrement de cette version ne doit contenir les données aux endroits où elles ont été trouvées. La nouvelle version doit aussi tourner une journée et envoyer au moins autant de journaux ou de spans que l'ancienne dans l'heure où la fuite a été vue pour la dernière fois. Le problème est alors **Corrigé dans le code**. Une seule valeur modifiée, ou un seul enregistrement qui contient encore les données, signifie que le correctif n'a pas arrêté la fuite, et une version qui envoie trop peu en une semaine ne permet pas de conclure. Les déploiements sont rapprochés par leur commit : enregistrez-les avec `oneuptime deploy`, ou envoyez `vcs.ref.head.revision` (voir [Déploiements et changements](/docs/telemetry/change-events)).
- **Une fuite dans des métriques ou des relectures de session.** Elle est prouvée de la même façon, par la version qui a écrit chaque enregistrement : les points de données d'une métrique la nomment parmi leurs attributs, les journaux et spans du navigateur d'une application RUM par la version pour laquelle ses source maps ont été envoyées, et ses sessions par la version d'application qu'envoie l'enregistreur de sessions. Les données d'une métrique qu'une règle de pipeline retire, ou dont elle abandonne les points, ne laissent rien à lire : cette fuite ne peut donc pas être jugée ; une règle **Masquer l'attribut** laisse sa valeur de remplacement à lire.
- **La configuration d'un magasin de données.** Quand la pull request est fusionnée, ses magasins de données sont aussitôt relus. Chaque problème dont le contrôle réussit ensuite est **Corrigé dans le code d'infrastructure**. Quand un magasin échoue encore à son contrôle lorsqu'il est relu un jour après la fusion, le correctif a été **fusionné, non appliqué** : les propriétaires du magasin et la personne qui a demandé la pull request reçoivent un e-mail, une seule fois, et les chronologies du problème et du magasin l'indiquent. C'est généralement un apply qui manque.
- **La règle de nettoyage est conservée.** Après un correctif de code vérifié, la règle de nettoyage qui a confiné la fuite reste en place, si bien qu'une régression est masquée dès son arrivée. Le problème indique que la règle n'a rien modifié depuis le correctif, et propose **Supprimer la règle**.
- **Une régression.** Un correctif vérifié reste surveillé ensuite : quand une règle conservée modifie de nouveau des valeurs, ou que l'analyse retrouve les données, le problème s'ouvre à nouveau et indique quelle version les a ramenées. Il reste ouvert jusqu'à ce qu'il soit de nouveau corrigé, même tant qu'une règle masque les données.

Chaque étape figure dans la **Chronologie** du problème et dans celle du magasin de données, et Résultats IA compte les correctifs vérifiés par type (voir [Comment OneUptime AI s'en sort](/docs/ai/ai-sre#comment-oneuptime-ai-sen-sort)).

### Lier votre propre pull request

Un correctif que vous avez écrit vous-même est suivi de la même façon. Sur la page du problème, **Lier une pull request** prend l'adresse d'une pull request dans un dépôt connecté sous **Code** – sur GitHub, GitLab, Forgejo ou Gitea – et le problème la liste sous **Pull requests liées**, en indiquant si elle a été fusionnée. OneUptime la suit jusqu'à sa fusion, au déploiement qui la livre et à la preuve de la production, comme ci-dessus, et le problème est résolu en la nommant. Chaque étape figure dans la **Chronologie** du problème. Une pull request fermée sans fusion n'est plus suivie, et la retirer du problème arrête son suivi. Toute personne qui a le problème ouvert voit une pull request liée ou retirée, sa fusion, son déploiement et la preuve de la production au moment où ils se produisent, sans recharger, si elle peut lire les pull requests liées du problème.

Qui peut modifier le problème peut en lier une, dans un dépôt qu'il peut lire sous **Code**. Un problème en accepte jusqu'à 10. Une adresse qui n'est celle d'aucune pull request, un dépôt non connecté ou qu'il ne peut pas lire, une pull request fermée sans fusion ou déjà liée, et un problème dont le risque a été accepté ou qui n'est pas un problème sont refusés, chacun en disant pourquoi.

## L'analyse d'OneUptime AI

Tant que **Travailler sur les nouveaux problèmes** est activé dans **Sécurité des données → IA**, OneUptime AI analyse de lui-même chaque problème nouveau ou rouvert de gravité Critique ou Élevée, avant que quiconque ne l'ouvre ; vos règles d'IA de Sécurité des données peuvent en choisir d'autres. Tout problème peut être analysé depuis sa page avec **Analyser le problème**. L'analyse ouvre la **Vue d'ensemble** du problème, sous **Analyse d'OneUptime AI**, et répond à partir de ce que la Sécurité des données sait :

- s'il est réel : **Réel**, **Probablement voulu**, **Probablement une fausse détection** ou **Impossible à dire**, et pourquoi ;
- ce qu'il met en danger : les données et environ combien d'enregistrements, qui peut les atteindre, leurs copies dans d'autres magasins et les dossiers de sécurité qui les concernent ;
- ce que la correction casserait : les services vus en train d'utiliser le magasin, les identités qui ont utilisé leur accès au cours des 90 derniers jours et les autorisations que la correction supprime et que quelque chose utilise encore ;
- le chemin le plus court vers la correction : ce qui le contient maintenant, le code qui déclare le magasin et qui devrait s'en charger.

Chaque ligne nomme les faits sur lesquels elle repose, listés sous elle par un bouton tel que **Afficher les 3 faits sur lesquels elle repose**. Une ligne qui ne repose sur aucun fait est écartée, un verdict dont le motif ne repose sur aucun est **Impossible à dire**, et un magasin de données restreintes n'est jamais **Probablement voulu** sur la seule parole d'OneUptime AI. Une ligne qui repose sur quelque chose que vous ne pouvez pas lire, comme qui peut atteindre le magasin, vous est masquée, et le dit.

OneUptime AI ne modifie jamais le problème : son statut et sa gravité restent l'affaire de son contrôle et de vous. Pour **Probablement voulu**, il propose **Accepter le risque** avec le motif rédigé, et **Public par conception** pour un magasin public ; pour **Probablement une fausse détection**, **Pas un problème** avec le motif rédigé. Rien ne change tant que vous n'avez pas choisi.

L'analyse est conservée sur le problème, avec une entrée dans sa **Chronologie** à chaque fois qu'elle est rédigée, dans la langue choisie par la plupart des membres de votre projet (**Analyser à nouveau** la rédige dans la vôtre). Elle n'est rédigée à nouveau que si ce sur quoi elle repose a changé : ouvrir le problème ne demande donc rien à OneUptime AI ; **Analyser à nouveau** le demande quand même. **Problèmes** filtre et affiche les problèmes par **Verdict d'OneUptime AI**. Ce qu'elle envoie, et n'envoie jamais, figure dans [OneUptime AI dans la Sécurité des données](/docs/data-security/ai). Avec l'IA désactivée, il n'y a pas d'analyse.

## Corriger d'ici

Un problème ouvert qu'une seule modification des paramètres d'un magasin de données corrige - un bucket public, un instantané partagé, un bucket dont les fichiers supprimés ne peuvent pas être récupérés - peut être corrigé depuis sa page. Au-dessus des étapes dans la console, **Corriger d'ici** propose la modification qui le corrige :

| Le problème | Son magasin de données | Le bouton | Ce qu'il modifie |
| --- | --- | --- | --- |
| `public-read`, `public-write` ou `public-access-not-blocked` | Un bucket S3, un compte de stockage Azure ou un bucket Cloud Storage | **Bloquer l'accès public** | Active les quatre paramètres Block Public Access du bucket, désactive l'accès anonyme aux blobs du compte de stockage, ou impose la prévention de l'accès public du bucket |
| `snapshot-public` ou `snapshot-shared-externally` | Un instantané RDS, une base de données RDS, ou un cluster Aurora ou DocumentDB | **Révoquer le partage** | Cesse de partager l'instantané, ou chaque instantané manuel partagé de la base de données, avec tout le monde et avec les comptes extérieurs à ceux que vous avez connectés |
| `deleted-data-not-recoverable` | Un bucket S3 ou un bucket Cloud Storage | **Activer le versioning** | Conserve la version précédente de chaque objet écrasé ou supprimé, jusqu'à ce qu'une règle de cycle de vie la retire |
| `deleted-data-not-recoverable` | Un compte de stockage Azure | **Activer la suppression réversible** | Conserve les blobs et conteneurs supprimés pendant 14 jours, pour qu'ils puissent être restaurés |
| `object-acls-enabled` | Un bucket S3 | **Désactiver les ACL d'objet** | Règle Object Ownership sur Bucket owner enforced, pour que la stratégie du bucket décide seule qui le lit |
| `object-acls-enabled` | Un bucket Cloud Storage | **Activer l'accès uniforme** | Active l'accès uniforme au niveau du bucket, pour que la stratégie IAM du bucket décide seule qui le lit |
| `encryption-in-transit-not-enforced` ou `weak-tls` | Un compte de stockage Azure | **Exiger le transfert sécurisé** | Active le transfert sécurisé et fixe la version TLS minimale à 1.2, pour que le compte n'accepte plus que HTTPS avec TLS 1.2 ou ultérieur |
| `no-point-in-time-recovery` | Une table DynamoDB | **Activer la restauration à un instant donné** | Permet de restaurer la table à n'importe quelle seconde des 35 derniers jours |

Il demande d'abord confirmation, en indiquant ce qui change, ce qui cesse de fonctionner et ce que cela coûte. Il modifie les paramètres du magasin de données, jamais ses données, et ne modifie rien de ce qui est déjà comme il faut. Un magasin de données marqué **Public par conception** n'est jamais bloqué.

Il agit via la connexion cloud du magasin de données, donc la connexion doit avoir **Réponse de sécurité des données** activé et sa commande de configuration exécutée à nouveau (voir [Configurer la Sécurité des données](/docs/data-security/setup#laisser-sécurité-des-données-fermer-une-exposition)). D'ici là, le panneau indique ce qu'il faut activer. Le magasin de données est contrôlé à nouveau juste après, et le problème se résout de lui-même dès que son contrôle réussit. La **Chronologie** du problème et la **Chronologie** du magasin de données indiquent ce qui a été fait, et par qui.

## Problèmes d'une même cause

Un module Terraform qui désactive les journaux d'accès crée quarante buckets avec quarante problèmes. La sécurité des données rassemble les problèmes qu'une même erreur a causés, pour que leur cause soit corrigée une seule fois.

**Regrouper par cause** dans **Problèmes** affiche chaque groupe au-dessus de la liste : « 40 problèmes, une seule cause : le module static-site », ce que son contrôle trouve, combien sont corrigés et combien restent. Ses magasins de données se déplient en dessous, chacun menant à son problème, et les filtres de la liste les réduisent comme ils réduisent les lignes. Les problèmes sans groupe sont listés sous les groupes. Le regroupement s'active dès qu'un groupe compte cinq problèmes, et votre navigateur garde votre choix.

Ce sont des faits qui forment un groupe, jamais OneUptime AI. Les problèmes d'un même contrôle, sur des magasins de données d'un même cloud, forment un groupe quand leurs magasins partagent l'un de ces faits, du plus fort au plus faible :

| Fait | Où il est lu |
| --- | --- |
| Le code qui les déclare | Un fichier d'un dépôt connecté nommé d'après le module ou la stack que nomment leurs balises |
| Leur stack | La balise propre à la stack CloudFormation, ou une balise qui nomme une stack |
| Une balise | Une balise qui nomme le module, la stack ou le composant qui les a créés, comme `module` ou `component` |
| Qui les a créés | L'identité qui les a créés d'après le journal des changements du cloud, pour les magasins dont les balises ne nomment rien de ce qui les a créés |
| Un modèle de nom | Une partie de leurs noms que peu d'autres magasins ont, comme `static-site-*` |

Un groupe compte au moins deux problèmes, un problème appartient à un groupe au plus, et un problème reste dans son groupe tant que son magasin de données partage le fait du groupe. Une partie du nom que beaucoup de vos magasins du même cloud ont en commun, comme le nom de votre entreprise, ne forme pas de groupe. Tant que **Travailler sur les nouveaux problèmes** est activé dans **Sécurité des données → IA**, OneUptime AI nomme chaque groupe à partir de ses faits, comme « le module static-site désactive les journaux d'accès », et un nom qui dit quelque chose que ses faits ne disent pas n'est pas gardé. Sinon, un groupe porte le nom de son fait.

**Corriger la cause** sur un groupe dit ce qu'il change, ce qu'il laisse de côté et pourquoi, avant que rien ne change :

- **Une seule pull request**, pour les magasins de données déclarés en code : OneUptime AI modifie le module ou le fichier qui les déclare, dans le dépôt que vous confirmez, plutôt que chaque magasin. La pull request liste chaque magasin et chaque problème qu'elle corrige, et apparaît sous **Code** et dans la **Chronologie** de chaque problème. Elle demande ce que demande **Corriger avec l'IA** : l'autorisation de modifier les problèmes de sécurité des données, et un dépôt où OneUptime AI peut travailler.
- **Une seule approbation**, pour les magasins de données créés dans la console : sur chacun, le changement que fait [Corriger d'ici](#corriger-dici) pour son type de magasin, via sa connexion cloud. Les changements sont listés type par type, chacun avec ce qu'il change, ce qui cesse de fonctionner et ce qu'il coûte, comme Corriger d'ici le dit (un instantané partagé cesse d'être partagé, alors qu'une base de données cesse de partager chacun de ses instantanés manuels), et une seule approbation les fait tous. Elle demande l'autorisation de modifier les magasins de données.
- **Laissés de côté** : un magasin marqué **Public par conception** n'est jamais bloqué. Un magasin dont l'analyse dit que la correction retirerait un accès que quelque chose utilise encore attend que vous cochiez **Le corriger quand même**. Un magasin qu'aucune connexion cloud ne laisse modifier par la sécurité des données est laissé à sa console, avec la raison.

Quand un groupe a les deux sortes de magasins, un seul clic fait les deux parties, et chacune peut être laissée de côté. Chaque problème se résout de lui-même dès que son contrôle réussit, et le groupe dit combien il en reste jusqu'à ce qu'il n'en reste aucun. Un groupe dont tous les problèmes sont corrigés reste dans la liste pendant sept jours.

Une correction qu'OneUptime AI a faite pour un groupe est prouvée dès que chaque problème qu'elle a corrigé a été clos par cette correction : pour une pull request, chaque problème qu'elle liste résolu comme **Corrigé dans le code d'infrastructure** par elle ; pour l'approbation unique, chaque problème dont elle a changé le magasin résolu comme **Corrigé depuis ici**, par le changement qu'elle a fait. Un problème accepté, marqué comme n'étant pas un problème, résolu par une personne ou supprimé ne prouve rien, et un magasin que l'approbation a laissé de côté, ou trouvé déjà comme il doit être, n'est pas attendu. [Résultats IA](/docs/ai/ai-sre#comment-oneuptime-ai-sen-sort) compte une correction prouvée parmi les changements qui ont fonctionné.

OneUptime AI propose la correction de chaque groupe comme le disent vos règles d'IA de sécurité des données : sans règle, la pull request vous attend dans **Sécurité des données → IA**, et une règle dont la **Correction** est **Sans demander** l'ouvre d'elle-même. Un changement via les connexions cloud vous attend toujours. Chaque problème ouvert visé par une proposition le dit dans sa **Chronologie** quand OneUptime AI propose la correction du groupe, puis de nouveau quand quelqu'un la refuse ou qu'elle expire. Une proposition plus récente qui en remplace une encore en attente ne le dit qu'aux problèmes que la précédente n'avait pas prévenus, et un groupe de plus de 200 problèmes ouverts reste silencieux. Sur un dossier de sécurité des données, l'étape **Fix the code with AI** d'un playbook demande la pull request du groupe du dossier, et une pull request à part pour chacun des problèmes du dossier qui ne sont dans aucun groupe. Un problème d'un groupe le dit sous **Analyse d'OneUptime AI**, avec **Corriger la cause**.

Une personne dont la lecture des problèmes de sécurité des données est limitée à des étiquettes voit chaque groupe réduit aux magasins de données qu'elle peut lire : ses nombres ne comptent que les problèmes de ces magasins, et il porte le nom de son fait tel que ces magasins le donnent, jamais le nom donné par OneUptime AI, qui peut parler de magasins qu'elle ne peut pas lire. Un groupe dont elle ne peut lire qu'un seul problème n'est pas affiché, et ce problème reste dans sa liste. **Corriger la cause** modifie chaque magasin que la cause a créé ; il faut donc pouvoir lire les problèmes de sécurité des données de tout le projet : elle voit ce que la correction ferait, et pourquoi elle ne peut pas la faire.

## Où les données d'un problème de télémétrie ont été trouvées

Un problème de télémétrie - **Des données sensibles arrivent dans votre télémétrie** ou **Des secrets arrivent dans votre télémétrie** - nomme dans sa preuve chaque type de données qu'aucune règle de nettoyage ne masque, par exemple "2 kinds of sensitive data are not scrubbed: IP address, Ireland PPS number." Sa page montre où se trouve chacun d'eux, sous **Où cela a été trouvé** :

- **Quoi et où.** Chaque type de données avec sa sensibilité, et l'endroit de la télémétrie où il se trouve : un attribut comme `attributes.user.pps`, le corps d'une ligne de journal, le message d'une exception, un prompt. En dessous, combien de valeurs échantillonnées correspondaient, quand une analyse l'a vu pour la dernière fois, et ses échantillons masqués. Le service, ou l'application RUM, renvoie à ses journaux, traces, métriques, exceptions ou relectures de session.
- **Les enregistrements où les données ont été vues.** **Afficher les enregistrements où elles ont été vues** montre les enregistrements mêmes dans lesquels la dernière analyse les a trouvées - chaque analyse en conserve jusqu'à 10 avec la détection - ou, pour une détection antérieure à cette conservation, les enregistrements écrits pendant l'heure que cette analyse a lue. Chacun montre sa ligne - une ligne de journal, l'attribut d'un span, le message d'une exception, un prompt - coupée autour des données, qui sont mises en évidence, chaque valeur sensible qu'elle contient étant masquée comme le sont les échantillons d'une détection, et indique ce qu'est l'enregistrement (une ligne de journal et sa gravité, un span et son nom, une exception et son type, un appel d'IA, une session, le point de données d'une métrique et sa métrique), quand il a été écrit et quel service l'a envoyé. Chacun s'ouvre là où OneUptime l'affiche déjà : **Ouvrir la trace** centre la vue de la trace sur le span, **Ouvrir dans Journaux** ouvre cette ligne même dans l'explorateur de journaux, au-dessus des lignes de son span dans les minutes qui l'entourent, **Ouvrir l'exception** montre le groupe de l'exception, **Ouvrir la relecture de session** rejoue la session, et **Ouvrir dans Métriques** ouvre l'explorateur de métriques sur la métrique du point, regroupée par l'attribut sous lequel se trouvent les données. Les trois premiers enregistrements s'affichent, les autres sont à un clic, et la première détection affiche ses enregistrements à l'ouverture de la page. Une fois que la rétention de la télémétrie ne les conserve plus, la détection le dit et affiche ses échantillons masqués à la place.
- **Nettoyer.** À côté de chaque détection pas encore masquée, **Nettoyer** crée la règle qui la masque à l'ingestion (voir [Nettoyer](/docs/data-security/telemetry#nettoyer)). Là où aucune règle ne le peut, comme pour le nom d'une métrique ou l'utilisateur, les traits et les attributs d'une session, il dit pourquoi à la place. Sur le nom d'une métrique, **Abandonner cette métrique** peut cesser de stocker ces métriques jusqu'à ce que le code soit corrigé (voir [Abandonner cette métrique](/docs/data-security/telemetry#abandonner-cette-métrique)). Une détection déjà nettoyée reste dans la liste, marquée **Nettoyé** (**Abandonné** pour le nom d'une métrique), pour que vous voyiez ce qui reste. Le problème se résout de lui-même dès que chaque détection qui le cause est nettoyée et que le magasin de données est contrôlé à nouveau.

**Sécurité des données > Dans votre télémétrie** liste les détections de la télémétrie de chaque service, en commençant par celles qu'aucune règle ne masque. Sur chaque ligne, **Afficher les enregistrements** ouvre les mêmes enregistrements à côté de la liste, avec **Nettoyer** en dessous, pour qui peut lire les échantillons masqués.

La liste contient les détections que le contrôle compte : celles au moins moyennement sûres qu'une valeur a confirmées, ou qu'une personne a confirmées, vues au cours des 30 derniers jours et non marquées comme non sensibles. Une valeur n'est jamais montrée en entier ici : ouvrez l'enregistrement pour la voir, ce qui demande la même autorisation que lire cette télémétrie n'importe où ailleurs. Les enregistrements sont donc montrés à qui peut lire les échantillons masqués - les Membres de la sécurité et au-delà - et peut lire les journaux, traces, métriques, exceptions ou sessions de ce service ; les Lecteurs de la sécurité voient ce qui a été trouvé et où, sans échantillons ni enregistrements. Une valeur qui n'est qu'une valeur de test, une valeur que le projet autorise, ou une valeur déjà masquée à l'ingestion par une règle de nettoyage n'est pas une correspondance.

## Paramètres des contrôles

**Sécurité des données → Paramètres → Vérifications** liste chaque contrôle par groupe, avec ce qu'il recherche et la gravité qu'obtient un échec pour chaque sensibilité. Chaque contrôle peut être ajusté pour le projet, et chaque modification s'enregistre aussitôt :

- **Son interrupteur** désactive le contrôle, quand il ne correspond pas à votre façon de travailler. Ses problèmes ouverts et acceptés sont résolus, et indiquent que le contrôle ne s'exécute plus.
- **Sa gravité** est **Par sensibilité** par défaut, ou une seule gravité qu'obtient chaque échec du contrôle, quoi que contienne son magasin de données. Elle vaut aussi pour les problèmes ouverts du contrôle, et un problème qu'elle rend Critique déclenche alors son dossier et son alerte (voir [Intégrations de Sécurité des données](/docs/data-security/integrations)).

Pour faire taire un contrôle sur un seul magasin de données, acceptez le risque sur le problème de ce magasin de données, ou marquez le problème comme n'étant pas un problème. Pour une détection erronée plutôt qu'un problème sans importance, marquez plutôt la détection comme non sensible (voir [Types de données sensibles](/docs/data-security/data-types#non-sensible-et-jamais-sensible)).

**Contrôler maintenant** sur un magasin de données relit sa configuration et exécute ses contrôles. **Analyser maintenant** échantillonne son contenu, et ses contrôles s'exécutent à la fin de l'analyse.

## Prochaines étapes

:::cards
- [Intégrations de Sécurité des données](/docs/data-security/integrations): Dossiers de sécurité, alertes et e-mails aux propriétaires quand un problème s'ouvre.
- [Flux de données, accès et résidence](/docs/data-security/flows-access-residency): Les accès, les copies et les régions que lisent plusieurs contrôles.
- [Conformité de Sécurité des données](/docs/data-security/compliance): Les exigences des référentiels dont chaque contrôle est une preuve.
:::
