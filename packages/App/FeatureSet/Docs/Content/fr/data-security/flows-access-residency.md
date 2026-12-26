# Flux de données, accès et résidence

Savoir ce que contient un magasin de données, ce n'est que la moitié du travail. Sécurité des données détermine aussi où vont ces données - quels services utilisent le magasin de données, quels fournisseurs d'IA et hôtes extérieurs les données atteignent, et où elles ont été copiées -, qui peut accéder à chaque magasin de données, et s'il réside dans les régions où il en a le droit. Tout cela vient de preuves dont OneUptime dispose déjà : vos traces, les propres paramètres d'accès de votre cloud, et les empreintes de ce que les analyses ont trouvé.

:::cards
- [Flux de données](#flux-de-données): Services, fournisseurs d'IA, hôtes extérieurs et copies.
- [Qui peut accéder à un magasin de données](#qui-peut-accéder-à-un-magasin-de-données): Chaque identité et chaque autorisation, ce que chaque identité atteint, et à quel point le magasin de données est exposé.
- [Règles de résidence](#règles-de-résidence): Les régions où chaque sorte de données peut résider.
:::

## Flux de données

```mermaid title="Les quatre sortes de flux"
flowchart LR
    service["Un service"] -->|"Utilise"| db["Une base de données"]
    service -->|"Fournisseur d'IA"| ai["Un fournisseur d'IA"]
    service -->|"Hôte externe"| host["Un hôte extérieur"]
    prod["Un magasin de production"] -->|"Copier"| test["Un magasin de test"]
```

| Flux | Ce que cela signifie | D'où il vient |
| --- | --- | --- |
| **Utilise** | Un service communique avec un magasin de données. | La carte des services, que OneUptime déduit des spans client de vos services toutes les dix minutes. Chaque base de données qui y figure est rattachée à son magasin de données par nom, adresse ou point de terminaison, si bien qu'une base de données qu'aucune autre source ne liste devient un magasin de données à part entière. |
| **Fournisseur d'IA** | Un service envoie des données à un fournisseur d'IA. | Les appels d'IA des traces du service sur les 7 derniers jours, qui nomment le fournisseur qu'ils atteignent. |
| **Hôte externe** | Un service appelle un hôte extérieur à vos systèmes. | Les services distants de la carte des services, d'après l'adresse à laquelle ils sont appelés. |
| **Copier** | Un magasin de données contient des valeurs d'un autre. | Les empreintes des valeurs trouvées par chaque analyse : deux magasins de données partagent des données quand leurs empreintes d'un même type de données se recouvrent pour moitié ou plus. |

Un flux transporte les types de données que contient sa source, et leur sensibilité. Un flux est confirmé quand une analyse a prouvé que les données sont là, et pas seulement qu'il existe un chemin vers elles : une copie l'est toujours, et un flux vers un fournisseur d'IA l'est quand les conversations IA du service contiennent des données de niveau Confidentiel ou Restreint. Un flux qui n'est pas revu pendant 30 jours est abandonné. Un appel est vu quand le service le fait, et une copie quand les analyses trouvent les valeurs communes dans les deux magasins. Une copie prend donc fin 30 jours après que les données ont disparu de l'un d'eux, et le problème à son sujet se résout de lui-même.

Trois contrôles lisent les flux. [Des données de production ont été copiées dans un magasin de données hors production](/docs/data-security/checks-and-issues#hygiène-des-données) échoue sur la destination d'une copie. Une copie part du magasin de données de production quand un seul des deux est en production, et sinon du magasin de données que OneUptime a trouvé en premier. [Des données sensibles sont envoyées à un fournisseur d'IA](/docs/data-security/checks-and-issues#ia) échoue sur les conversations IA d'un service quand elles contiennent des données sensibles, et nomme les fournisseurs qu'elles ont atteints. [Des données sensibles que personne n'a utilisées depuis 90 jours](/docs/data-security/checks-and-issues#hygiène-des-données) échoue sur un magasin de données sensibles qu'aucun service n'a été vu utiliser depuis 90 jours.

### Comment les empreintes restent privées

Une copie est trouvée sans les valeurs de l'un ou l'autre magasin de données. Pour chaque type de données qu'elle trouve avec une confiance Élevé, une analyse résume les valeurs qu'elle a lues sous forme de MinHash : 128 cases, chacune le plus petit résultat d'une fonction de hachage sur les valeurs, dont seuls les 16 bits de poids faible sont conservés. Deux résumés concordent sur à peu près autant de cases que leurs deux ensembles de valeurs se recouvrent, donc comparer des résumés estime quelle part d'un magasin de données se trouve dans l'autre.

- **Les valeurs sont hachées avec une clé propre au projet** (HMAC-SHA256), donc personne sans la clé ne peut tester une valeur connue contre un résumé, et les résumés de deux projets ne peuvent jamais être comparés.
- **Seuls 16 bits de chaque minimum sortent de l'analyse.** Aucune valeur, ni aucun hachage d'une valeur, ne peut être retrouvé à partir d'un résumé.
- **Un résumé porte sur un type de données, pas sur un champ.** Un magasin de données en a un pour chaque type de données qui y a été trouvé avec une confiance Élevé, et rien de plus. Il disparaît quand aucune analyse n'y a trouvé ce type depuis 30 jours.

## Qui peut accéder à un magasin de données

La lecture de la configuration transforme les propres paramètres d'accès de chaque cloud - stratégies et ACL de bucket, attributions de rôles Azure, liaisons IAM Google Cloud, partages d'instantanés et, sur AWS, les propres stratégies IAM de chaque rôle et de chaque utilisateur - en une seule liste de qui peut accéder au magasin de données, sur sa page **Qui peut y accéder**. Les services que la carte des services montre en train d'appeler le magasin de données y figurent aussi :

| Colonne | Ce qu'elle indique |
| --- | --- |
| **Qui** | Qui ou quoi a accès, tel que le cloud le nomme : `*`, un ID de compte, un ARN, un e-mail, un compte de service, un service. Une identité inutilisée depuis 90 jours est marquée comme telle. |
| **Type** | Public, Compte, Rôle, Utilisateur, Groupe, Principal de service, Compte de service ou Service. |
| **Niveau d'accès** | Lecture, Écriture ou Administrateur. |
| **Accordé via** | Ce qui l'accorde : une stratégie de bucket, une ACL, une stratégie IAM, un rôle qu'elle peut assumer, une attribution de rôle, une liaison IAM ou un partage d'instantané - ou, pour un service, le fait que des traces l'ont vu utiliser le magasin de données. |
| **Portée** | N'importe qui sur Internet, en dehors de vos comptes - les comptes, abonnements et projets connectés à OneUptime - ou vos comptes. |
| **Dernière utilisation** | Quand l'identité a utilisé son accès pour la dernière fois, selon le cloud, ou quand la carte des services a vu le service appeler le magasin de données pour la dernière fois. |

La liste est relue à chaque lecture de la configuration, et une autorisation que le cloud ne signale plus est retirée. [Plus de 25 identités peuvent lire des données de niveau Restreint](/docs/data-security/checks-and-issues#accès) compte les lecteurs qui y figurent, et [Des identités inutilisées depuis 90 jours peuvent encore y accéder](/docs/data-security/checks-and-issues#accès) échoue tant qu'une identité inutilisée depuis 90 jours peut atteindre ses données sensibles. Les services qui utilisent un magasin de données sont ses flux **Utilise**.

D'après ce qu'elle lit, chaque magasin de données reçoit une exposition :

| Exposition | Ce que cela signifie |
| --- | --- |
| **Public** | N'importe qui sur Internet peut le lire. |
| **Autres comptes** | Des comptes extérieurs à vos comptes connectés peuvent y accéder. |
| **Accessible depuis Internet** | Son point de terminaison réseau accepte des connexions depuis Internet. |
| **Privé** | Seuls vos propres comptes et réseaux y accèdent. |
| **Inconnu** | OneUptime l'a vérifié, mais n'a pas pu le déterminer à partir de ce qu'il a pu lire. |
| **Pas encore vérifié** | OneUptime n'a pas encore vérifié comment il peut être atteint. |
| **Impossible à vérifier** | OneUptime n'a aucun moyen de vérifier comment ce type de magasin de données peut être atteint. |

Public l'emporte sur partagé, et partagé sur accessible : un bucket public également partagé avec un autre compte est Public. L'exposition s'ajoute au [score de risque](/docs/data-security/checks-and-issues#score-de-risque) d'un problème.

### Chaque identité, et ce qu'elle peut atteindre

Sur AWS, la lecture liste une fois les utilisateurs et les rôles du compte, et décide comme IAM lesquels atteignent chaque bucket et chaque table DynamoDB, et comment : ce que leurs stratégies autorisent moins ce qu'elles refusent, les limites d'autorisations, et une autorisation qui ne vaut que sous conditions le dit. Un compte extérieur à vos comptes connectés qui peut assumer un rôle atteint ce que le rôle atteint. La dernière utilisation de chaque identité vient d'IAM pour les rôles, et du rapport d'identifiants du compte pour les utilisateurs.

**Sécurité des données → Accès** liste chaque identité qui peut atteindre vos magasins de données, la plus risquée en premier : ce qu'elle atteint et à quel point c'est sensible, le maximum qu'elle peut faire et quand elle a été utilisée pour la dernière fois, avec des filtres **En dehors de vos comptes**, **Non utilisée depuis 90 jours** et **Peut modifier des données sensibles**. Chacune ouvre sa propre page : chaque magasin de données qu'elle peut atteindre, le plus sensible en premier, et son score de risque partie par partie. En dessous, Accès liste chaque autorisation venant de l'extérieur de vos comptes.

| Ce qui s'ajoute au risque d'une identité | Points |
| --- | --- |
| Les données les plus sensibles qu'elle atteint | 50 pour Restreint, 30 pour Confidentiel, 10 pour Interne |
| Elle peut écrire dans un magasin de données Confidentiel ou Restreint, ou l'administrer | 15 |
| Elle est n'importe qui sur Internet, ou en dehors de vos comptes | 20 pour n'importe qui, 15 pour l'extérieur |
| Elle n'a pas été utilisée depuis 90 jours et atteint des données Interne, Confidentiel ou Restreint | 10 |
| Le nombre de magasins de données sensibles qu'elle atteint | 1 pour chacun, jusqu'à 5 |

Le score vaut au plus 100. Un rôle d'un compte extérieur qui peut modifier un magasin de données de numéros de carte obtient 50 + 15 + 15 + 1 = 81.

## Voir les chemins d'un magasin de données sur une seule carte

La **Vue d'ensemble** d'un magasin de données dessine sur une seule carte qui peut y accéder et où ses données peuvent aller, de sorte qu'un chemin en plusieurs étapes se lit d'un coup d'œil. À gauche, qui peut accéder au magasin de données : une carte par identité, quel que soit le nombre d'autorisations qu'elle détient, avec une flèche vers le magasin qui indique le plus qu'elle peut faire : rouge depuis n'importe qui sur Internet, orange depuis l'extérieur de vos comptes. Viennent ensuite les services qui utilisent le magasin de données, et à droite, où ses données peuvent aller depuis eux : les fournisseurs d'IA et les hôtes externes que ces services appellent, et les magasins de données qui en conservent des copies.

Une flèche qui transporte des données est colorée selon leur sensibilité, et en pointillés tant qu'une analyse n'a pas trouvé les données à l'autre bout. Les appels d'un service vers l'IA et vers l'extérieur disent où les données du magasin peuvent aller, non qu'elles y sont allées : leurs flèches restent donc en pointillés jusqu'à ce qu'une analyse les confirme. Chaque colonne montre d'abord ses cartes les plus risquées et regroupe le reste dans une carte qui ouvre **Qui peut y accéder** ou **Flux de données**, où chacune est listée. Cliquez sur une carte pour ouvrir son identité, son service ou son magasin de données.

## Règles de résidence

Une règle de résidence indique où une sorte de données peut résider. Ajoutez-en une dans **Sécurité des données → Paramètres → Règles de résidence** :

| Champ | Ce qu'il fait |
| --- | --- |
| **Nom** | Ce qu'est la règle, par exemple Les données personnelles de l'UE restent dans l'UE. |
| **Régions autorisées** | Les régions où ces données peuvent être stockées et copiées, écrites comme votre cloud les nomme. Une règle sans région ne contrôle rien. |
| **Catégories de données** | Les catégories de données qu'elle couvre. Vide couvre toute sorte de données personnelles. |
| **Données sur des personnes situées dans** | Uniquement les données sur des personnes situées dans ces pays, sous forme de codes ISO 3166-1 comme `DE` ou `IN`. Vide couvre les données sur des personnes situées n'importe où. |
| **Description** | À quoi sert la règle, par exemple Les données de nos clients de l'UE sont stockées uniquement dans l'UE. |
| **Activé** | Si les magasins de données sont contrôlés par rapport à la règle. |

Un magasin de données enfreint une règle quand il contient des données que la règle couvre, et que sa propre région, ou une région vers laquelle ses données sont copiées, ne correspond à aucune des régions autorisées. Les copies sont les régions vers lesquelles les données d'un magasin de données sont répliquées : la réplication S3, la copie géo-redondante d'un compte de stockage, les réplicas d'une base de données. Le magasin de données échoue alors au contrôle [Des données sont stockées hors des régions où elles peuvent résider](/docs/data-security/checks-and-issues#résidence), avec la région et la règle qu'il a enfreinte.

### Régions et caractères génériques

Un `*` dans une région autorisée remplace n'importe quels caractères, majuscules et minuscules sont équivalentes, et le motif doit correspondre à la région entière :

| Région autorisée | Correspond à | Ne correspond pas à |
| --- | --- | --- |
| `eu-*` (AWS) | `eu-west-1`, `eu-central-1` | `us-east-1`, `us-eu-1` |
| `europe-*` (Google Cloud) | `europe-west1`, `europe-north1` | `us-central1` |
| `westeurope` (Azure) | `westeurope` | `northeurope` |

Listez un motif pour chaque cloud que vous utilisez : `eu-*`, `europe-*`, `westeurope` et `northeurope` ensemble gardent les données en Europe sur les trois.

### À qui se rapportent les données d'un magasin de données

OneUptime déduit des données elles-mêmes à qui se rapportent les données d'un magasin de données. Un type de données propre à un pays indique que les personnes concernées se trouvent dans ce pays : un numéro fiscal allemand indique `DE`, un numéro Aadhaar indien `IN`, un numéro NHS britannique `GB`. Le magasin de données liste ces pays comme pays de ses personnes concernées, et une règle limitée aux personnes de certains pays ne couvre que les magasins de données qui contiennent leurs données. [Types de données sensibles](/docs/data-security/data-types#types-de-données-intégrés) indique le pays de chaque type de données qui en a un.

## Prochaines étapes

:::cards
- [Contrôles et problèmes de Sécurité des données](/docs/data-security/checks-and-issues): Chaque contrôle qu'alimentent ces flux, ces autorisations et ces règles.
- [Conformité de Sécurité des données](/docs/data-security/compliance): Comment la résidence et l'accès comptent pour le RGPD, la LGPD et la DPDP.
- [Topologie](/docs/telemetry/topology): La carte des services d'où viennent les flux.
:::
