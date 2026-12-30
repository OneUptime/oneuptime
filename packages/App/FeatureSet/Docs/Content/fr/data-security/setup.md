# Configurer la Sécurité des données

Sécurité des données ne lit que ce que vous lui permettez. Chaque connexion cloud est lue à l'un de trois niveaux, une base de données ou un cluster de recherche que vous exploitez est lu avec une chaîne de connexion que vous lui donnez, et la télémétrie ne demande rien. Cette page indique ce que chaque choix permet à OneUptime de lire, les autorisations exactes qu'il accorde, et ce que OneUptime conserve de ce qu'il lit.

:::cards
- [Choisir un niveau](#choisir-un-niveau-pour-chaque-connexion): Désactivé, Configuration uniquement, ou Configuration et échantillons de contenu.
- [Ce qu'accorde chaque niveau](#ce-quaccorde-chaque-niveau): Les actions AWS, et les rôles Azure et Google Cloud.
- [Analyser un magasin de données que vous exploitez](#analyser-un-magasin-de-données-que-vous-exploitez): Une chaîne de connexion en lecture seule, ou une sonde dans votre réseau.
- [Ce que OneUptime vérifie sur un magasin de données que vous exploitez](#ce-que-oneuptime-vérifie-sur-un-magasin-de-données-que-vous-exploitez): S'il répond sans identifiants, demandé depuis l'endroit où son analyse s'exécute.
- [Ce que conserve OneUptime](#ce-que-conserve-oneuptime): Des comptages, des emplacements et des échantillons masqués, jamais une valeur.
- [Laisser Sécurité des données fermer une exposition](#laisser-sécurité-des-données-fermer-une-exposition): Les seules écritures qu'une connexion peut recevoir, désactivées jusqu'à ce que vous les activiez.
:::

## Choisir un niveau pour chaque connexion

| Niveau | Dans le formulaire | Ce que lit OneUptime |
| --- | --- | --- |
| Désactivé | **Désactivé** | Ni la configuration ni le contenu d'aucun magasin de données. Sécurité des données liste tout de même les magasins de données que connaît votre inventaire cloud, avec ce que l'inventaire en dit : si une base de données RDS est chiffrée, publique, protégée contre la suppression et sauvegardée, et si une table DynamoDB peut être restaurée à un instant donné. |
| Configuration | **Configuration uniquement** | La configuration de chaque magasin de données : qui peut y accéder, et comment il est chiffré, sauvegardé, versionné, journalisé, répliqué et étiqueté. Jamais de données, et jamais de secret. |
| Contenu | **Configuration et échantillons de contenu** | Cela, plus des échantillons de ce que contiennent les buckets S3, les comptes de stockage Azure, les buckets Cloud Storage et les jeux de données BigQuery. |

Chaque connexion démarre à **Désactivé**. [Connecter un compte cloud](/docs/telemetry/cloud-accounts#sécurité-des-données) montre mot pour mot la commande qu'exécute chaque niveau sur chaque cloud. Pour changer le niveau d'une connexion :

:::steps
### Ouvrir la connexion

Allez dans **Cloud → Connecter**. Choisissez **Modifier** sur la connexion, ou connectez un nouveau compte.

### Choisir le niveau

Sous **Plus de champs**, réglez **Sécurité des données** sur le niveau voulu.

### Exécuter à nouveau la commande

La commande qu'affiche le formulaire change selon le niveau. Exécutez-la dans le shell de votre cloud, comme lors de la connexion : elle accorde ce dont le nouveau niveau a besoin, et rien de plus. Sélectionnez ensuite **Enregistrer les modifications**, ou **Connecter** pour une nouvelle connexion.
:::

Les lectures au nouveau niveau démarrent dans l'heure, et **Contrôler maintenant** ou **Analyser maintenant** sur un magasin de données en lance une aussitôt. OneUptime ne lit que ce qu'indique le niveau de la connexion, quoi que le rôle permette encore : baissez le niveau, et les lectures s'arrêtent aussitôt. Pour retirer aussi l'accès, exécutez la nouvelle commande : sur AWS, elle remplace la stratégie par celle du niveau inférieur. **Désactivé** n'ajoute rien, donc il laisse en place ce qu'une commande précédente a accordé. Retirez-le vous-même : sur AWS avec `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeDataSecurity`, et sur Azure et Google Cloud en retirant les rôles qu'a ajoutés le niveau de contenu.

## Ce qu'accorde chaque niveau

### Amazon Web Services

Le niveau de configuration place une deuxième stratégie en ligne, `OneUptimeDataSecurity`, sur le rôle, à côté de celle en lecture seule. Elle contient exactement les actions de lecture qu'appelle le lecteur de sécurité des données. Chacune lit un paramètre ; aucune ne lit de données ni n'écrit quoi que ce soit :

| Ce à quoi OneUptime les utilise | Actions |
| --- | --- |
| Lister les buckets, et lire qui peut accéder à chacun et comment il est chiffré, versionné, journalisé, copié et étiqueté | `s3:ListAllMyBuckets`, `s3:GetBucketLocation`, `s3:GetBucketPolicyStatus`, `s3:GetBucketPublicAccessBlock`, `s3:GetAccountPublicAccessBlock`, `s3:GetBucketAcl`, `s3:GetBucketPolicy`, `s3:GetEncryptionConfiguration`, `s3:GetBucketVersioning`, `s3:GetBucketLogging`, `s3:GetBucketOwnershipControls`, `s3:GetReplicationConfiguration`, `s3:GetBucketTagging` |
| Lire comment les bases de données sont accessibles, chiffrées et sauvegardées, et avec qui leurs instantanés manuels sont partagés | `rds:DescribeDBInstances`, `rds:DescribeDBClusters`, `rds:DescribeDBSnapshots`, `rds:DescribeDBSnapshotAttributes`, `rds:DescribeDBClusterSnapshots`, `rds:DescribeDBClusterSnapshotAttributes`, `dynamodb:ListTables`, `dynamodb:DescribeTable`, `dynamodb:DescribeContinuousBackups`, `redshift:DescribeClusters`, `redshift:DescribeLoggingStatus` |
| Lire la configuration des domaines de recherche, des caches et des systèmes de fichiers | `es:ListDomainNames`, `es:DescribeDomains`, `elasticache:DescribeReplicationGroups`, `elasticfilesystem:DescribeFileSystems` |
| Distinguer les propres clés d'AWS (alias/aws/...) des clés que vous gérez | `kms:ListAliases` |
| Lire quels utilisateurs et rôles atteignent chaque bucket et chaque table par leurs propres stratégies IAM, qui peut assumer chaque rôle, et quand chacun a été utilisé pour la dernière fois | `iam:GetAccountAuthorizationDetails`, `iam:GenerateCredentialReport`, `iam:GetCredentialReport` |

Les actions IAM permettent à **Accès** de nommer chaque rôle et chaque utilisateur qui atteint un magasin de données par ses propres stratégies, et quand chacun a été utilisé pour la dernière fois. Le rapport d'identifiants qu'IAM produit pour eux contient des dates et des indicateurs, jamais un mot de passe ni une clé. Une connexion configurée avant que Sécurité des données ne lise IAM ne lit que les propres stratégies de chaque magasin de données jusqu'à ce que sa commande soit exécutée de nouveau.

Le niveau de contenu ajoute trois actions à la même stratégie, chacune sur ses propres ressources :

| Action | Autorisée sur | À quoi elle sert |
| --- | --- | --- |
| `s3:ListBucket` | `arn:aws:s3:::*` | Lister les noms des objets d'un bucket |
| `s3:GetObject` | `arn:aws:s3:::*/*` | Lire les premiers octets d'un objet échantillonné |
| `kms:Decrypt` | `*`, uniquement quand `kms:ViaService` vaut `s3.*.amazonaws.com` | Lire un objet chiffré avec une clé KMS, via S3 uniquement : jamais un déchiffrement direct de quoi que ce soit d'autre que protège la clé |

Avec une **Clé d'accès** au lieu d'un rôle, la stratégie va sur un groupe, `OneUptimeDataSecurity`, auquel est ajouté l'utilisateur de la clé : IAM limite les stratégies en ligne propres à un utilisateur à 2 048 caractères au total, et la stratégie en lecture seule en prend la plupart. Une connexion qui lit toute une AWS Organization place la même stratégie dans le rôle de chaque compte.

:::details La stratégie complète au niveau de contenu
```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": [
        "s3:ListAllMyBuckets",
        "s3:GetBucketLocation",
        "s3:GetBucketPolicyStatus",
        "s3:GetBucketPublicAccessBlock",
        "s3:GetAccountPublicAccessBlock",
        "s3:GetBucketAcl",
        "s3:GetBucketPolicy",
        "s3:GetEncryptionConfiguration",
        "s3:GetBucketVersioning",
        "s3:GetBucketLogging",
        "s3:GetBucketOwnershipControls",
        "s3:GetReplicationConfiguration",
        "s3:GetBucketTagging",
        "rds:DescribeDBInstances",
        "rds:DescribeDBClusters",
        "rds:DescribeDBSnapshots",
        "rds:DescribeDBSnapshotAttributes",
        "rds:DescribeDBClusterSnapshots",
        "rds:DescribeDBClusterSnapshotAttributes",
        "dynamodb:ListTables",
        "dynamodb:DescribeTable",
        "dynamodb:DescribeContinuousBackups",
        "redshift:DescribeClusters",
        "redshift:DescribeLoggingStatus",
        "es:ListDomainNames",
        "es:DescribeDomains",
        "elasticache:DescribeReplicationGroups",
        "elasticfilesystem:DescribeFileSystems",
        "kms:ListAliases",
        "iam:GetAccountAuthorizationDetails",
        "iam:GenerateCredentialReport",
        "iam:GetCredentialReport"
      ],
      "Resource": "*"
    },
    {
      "Effect": "Allow",
      "Action": [
        "s3:ListBucket"
      ],
      "Resource": "arn:aws:s3:::*"
    },
    {
      "Effect": "Allow",
      "Action": [
        "s3:GetObject"
      ],
      "Resource": "arn:aws:s3:::*/*"
    },
    {
      "Effect": "Allow",
      "Action": [
        "kms:Decrypt"
      ],
      "Resource": "*",
      "Condition": {
        "StringLike": {
          "kms:ViaService": "s3.*.amazonaws.com"
        }
      }
    }
  ]
}
```
:::

### Microsoft Azure

Le niveau de configuration n'ajoute rien : le rôle **Monitoring Reader** de la connexion lit déjà la configuration de chaque ressource via Azure Resource Manager. Le niveau de contenu ajoute le rôle intégré **Storage Blob Data Reader**, sur la même étendue que la connexion : l'abonnement, ou le groupe d'administration racine du locataire.

### Google Cloud

Le niveau de configuration n'ajoute rien : le rôle **Cloud Asset Viewer** de la connexion lit déjà la configuration et la stratégie IAM de chaque ressource. Le niveau de contenu ajoute deux rôles, `roles/storage.objectViewer` et `roles/bigquery.dataViewer`, sur le projet ou l'organisation, et active l'API BigQuery, `bigquery.googleapis.com`.

## Laisser Sécurité des données fermer une exposition

Une connexion ne fait que lire, jusqu'à ce que vous en décidiez autrement. **Réponse de sécurité des données**, sous **Plus de champs** à côté de **Sécurité des données**, permet aussi à Sécurité des données de modifier les paramètres d'un magasin de données via la connexion : bloquer son accès public et cesser de partager ses instantanés, depuis le problème du magasin de données avec **Corriger d'ici** (voir [Contrôles et problèmes de Sécurité des données](/docs/data-security/checks-and-issues#corriger-dici)) et depuis les playbooks d'Opérations de sécurité, et activer un paramètre qui le protège, comme le versioning ou le transfert sécurisé, depuis son problème. Il est **Désactivé** jusqu'à ce que vous choisissiez **Fermer les expositions et corriger les paramètres**, et la commande qu'affiche alors le formulaire accorde ces écritures restreintes, à part :

| Cloud | Ce qu'ajoute la commande | Ce qu'elle permet |
| --- | --- | --- |
| AWS | Une troisième stratégie en ligne, `OneUptimeDataSecurityResponse` | `s3:GetBucketPublicAccessBlock`, `s3:PutBucketPublicAccessBlock`, `s3:GetBucketVersioning`, `s3:PutBucketVersioning`, `s3:GetBucketOwnershipControls`, `s3:PutBucketOwnershipControls`, `rds:DescribeDBSnapshotAttributes`, `rds:DescribeDBClusterSnapshotAttributes`, `rds:ModifyDBSnapshotAttribute`, `rds:ModifyDBClusterSnapshotAttribute`, `dynamodb:DescribeContinuousBackups` et `dynamodb:UpdateContinuousBackups` : le Block Public Access, le versioning et la propriété des objets d'un bucket, avec qui un instantané manuel est partagé, et la restauration à un instant donné d'une table |
| Azure | Un rôle personnalisé, `OneUptime Data Security Response`, sur l'étendue de la connexion | `Microsoft.Storage/storageAccounts/read`, `Microsoft.Storage/storageAccounts/write`, `Microsoft.Storage/storageAccounts/blobServices/read` et `Microsoft.Storage/storageAccounts/blobServices/write` : les paramètres d'un compte de stockage, comme l'accès anonyme aux blobs et le transfert sécurisé, et la suppression réversible de ses blobs, jamais ses clés |
| Google Cloud | Un rôle personnalisé, `oneuptimeDataSecurityResponse` | `storage.buckets.get` et `storage.buckets.update` : les paramètres d'un bucket, comme la prévention de l'accès public, l'accès uniforme et le versioning |

Rien de ce qu'il accorde ne lit de données, ne supprime quoi que ce soit ni ne change qui peut se connecter. Remettez-le sur **Désactivé** et Sécurité des données cesse aussitôt de l'utiliser. Pour retirer aussi l'accès sur AWS, supprimez la stratégie avec `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeDataSecurityResponse`.

Une connexion qui l'a activé plus tôt doit exécuter de nouveau sa commande pour ces paramètres : d'ici là, le cloud refuse la modification, et le panneau indique quelle autorisation manque.

## Pourquoi les échantillons de contenu sont facultatifs

Le niveau de configuration trouve ce qui est exposé : un bucket public, une base de données ouverte sur Internet, un chiffrement, des sauvegardes ou des journaux d'accès manquants. Il ne peut pas savoir ce que contient un magasin de données, donc un magasin de données où rien n'a été trouvé compte comme Public, la sensibilité la plus basse, et ses problèmes sont aussi graves qu'ils le seraient pour des données publiques. Un bucket public d'images de site web n'a rien d'urgent ; un bucket public de numéros de carte, si.

Les échantillons de contenu font la différence. Ils fixent la sensibilité de chaque magasin de données d'après ce qu'il contient, donc le même problème est Critique sur des numéros de carte et Faible sur des images. Ils trouvent aussi ce que seul le contenu montre : des secrets, des codes de sécurité de carte, des mots de passe conservés tels qu'ils ont été saisis, et des copies de données de production dans un magasin de données de test.

La plupart des équipes procèdent donc dans cet ordre : le niveau de configuration partout, puis les échantillons de contenu là où vous devez savoir ce que contient un magasin de données. L'analyse du contenu peut aussi être désactivée pour un seul magasin de données, avec **Analyser le contenu** dans les **Paramètres** du magasin de données, ou pour tout le projet.

## Ce que lit une analyse de contenu

Une analyse lit un peu d'un magasin de données, dans les limites du projet, et s'arrête au bout de 8 minutes, quoi qu'il reste. La suivante reprend à partir de là : elle ignore un objet qui n'a pas changé depuis sa lecture, sauf si celle-ci remonte à 7 jours ou plus.

- **Les buckets et les conteneurs** sont échantillonnés par sorte, pas par nombre. Les noms des objets sont d'abord listés, au plus dix fois autant que l'analyse peut en lire et jamais plus de 200 000. Chaque nom devient son motif, les dates, UUID, longues suites hexadécimales et nombres étant remplacés par `*`, donc `exports/2026-10-27/users-0001.csv` devient `exports/*/users-*.csv`. Les objets les plus récents de chaque motif sont lus, un de chaque avant un deuxième de n'importe lequel, et au plus 5 d'un même motif. L'analyse suivante commence par les motifs auxquels celle-ci n'est pas arrivée. Un bucket ou un conteneur qui contient plus d'objets qu'une analyse n'en liste demande plusieurs analyses, chacune reprenant après le dernier nom de la précédente : avec les limites par défaut, 1 000 000 d'objets demandent au plus 70 analyses, et davantage seulement là où une analyse ne peut pas lire un objet de chaque motif. Une telle analyse regarde aussi dans les dossiers, avec un quart de ses requêtes de liste, pour qu'un dossier attende rarement que tous les noms qui le précèdent soient listés. Parmi les dossiers qui ne diffèrent que par une date, un nombre ou un identifiant, elle regarde dans le dernier par ordre de nom. Chaque objet est lu depuis son début : au plus **Octets par objet** de celui-ci, et **Octets par analyse** au total. Une analyse échantillonne au plus 10 conteneurs d'un compte de stockage Azure, tous ensemble dans les mêmes limites, et la suivante commence par ceux qu'elle a laissés. Pour écarter un conteneur, ajoutez son nom suivi d'une barre oblique, comme `backups/`, aux **Exclusions d'analyse** du magasin de données.
- **Les fichiers sont lus selon ce qu'ils sont.** CSV et TSV par colonne, JSON et JSON Lines par chemin, `.env`, `.ini`, `.properties`, TOML et YAML par clé, XML et HTML par leur texte, les fichiers Word, Excel et PowerPoint par leur texte et leurs cellules, et tout le reste comme du texte libre. Un fichier gzip est d'abord décompressé. Les images, Parquet, Avro, PDF et autres formats binaires ne sont pas lus, et l'analyse le signale.
- **Les jeux de données et les bases de données** sont lus table par table : au plus **Tables par analyse** tables, et **Lignes par table** lignes de chacune.
- **Les clusters de recherche** sont lus index par index, comme une base de données l'est table par table : au plus **Tables par analyse** index, et **Lignes par table** documents de chacun, les plus récents d'abord quand l'index a un `@timestamp`. Un flux de données est lu comme un seul index, et les index dont les noms ne diffèrent que par des dates ou des nombres, comme `logs-2026.11.26` et `logs-2026.11.27`, comme un seul, au plus récent qui contient des documents. Les index propres au cluster, dont le nom commence par un point, ne sont pas lus. Chaque requête est un GET : l'analyse ne peut donc pas écrire dans le cluster, quoi que son utilisateur puisse faire. Une analyse lit au plus 10 000 documents d'un index.

Chaque analyse garde une trace de ce qu'elle a lu, par nom : les objets, tables ou services, jamais leur contenu. Ce qu'elle n'a pas pu lire - une requête que le cloud a refusée, le délai, le budget d'octets - devient un avertissement sur l'analyse, et l'analyse est marquée **Partiellement réussi**.

La **Vue d'ensemble** d'un magasin de données indique quand son contenu est analysé la prochaine fois. **Prochaine analyse du contenu** donne l'heure à laquelle quelque chose l'analyse, **Prévu maintenant** tant qu'il attend son tour, et **En retard** dès qu'il est en attente depuis une heure. Sinon, elle dit pourquoi rien ne l'analysera : **Désactivé** tant que **Analyser le contenu** est désactivé pour le magasin de données ou le projet, ou tant que le magasin de données n'est plus trouvé ; **Non analysé** quand OneUptime ne peut pas échantillonner ce type de magasin de données, ou que sa sonde ne peut pas l'analyser ; et **En attente** tant que sa sonde est déconnectée. La télémétrie d'un service est analysée **Toutes les heures**, avec l'analyse de télémétrie du projet. **Analyser maintenant** est désactivé, avec la raison, pour un magasin de données que rien n'analyserait. Une analyse en cours au moment où l'analyse du contenu est désactivée, ou où le projet est suspendu, ne garde rien de ce qu'elle a trouvé.

## Analyser un magasin de données que vous exploitez

Sécurité des données échantillonne les bases de données PostgreSQL, MySQL et SQL Server, ainsi que les clusters Elasticsearch et OpenSearch, de l'une de deux façons. Une base de données que surveille le produit Bases de données, ou avec laquelle vos services communiquent sur la carte des services, est déjà un magasin de données. Ajoutez vous-même tout autre magasin, avec **Ajouter un magasin de données que vous gérez** sous **Magasins de données** : dès que vous choisissez son **Type**, le formulaire indique ce que OneUptime y vérifiera et ce qu'il ne peut pas vérifier, et ne demande que ce que ce type lit. Un type que OneUptime n'échantillonne pas, comme MongoDB ou Redis, ne prend pas de chaîne de connexion : il est répertorié avec ses propriétaires, ses étiquettes et sa sensibilité, et son exposition indique **Impossible à vérifier**.

- **Depuis les workers de OneUptime.** Dans les **Paramètres** du magasin de données, réglez **Chaîne de connexion** sur une chaîne qui ne peut que lire, comme `postgresql://reader:password@db.internal:5432/app`, ou `https://reader:password@search.internal:9200` pour un cluster de recherche. Elle est chiffrée au repos et jamais renvoyée par l'API. Donnez-lui un utilisateur qui peut lire et rien d'autre. Sur OneUptime Cloud, les workers n'atteignent que des adresses sur Internet.
- **Depuis une sonde dans votre réseau.** Choisissez la sonde sous **Analyser depuis la sonde**, et saisissez dans **Variable de connexion de la sonde** le nom de la variable d'environnement de cette sonde qui contient la chaîne de connexion. La sonde lit le magasin de données depuis votre réseau et ne renvoie que ce qu'elle a trouvé : la chaîne de connexion n'atteint jamais OneUptime. Voir [Sondes personnalisées](/docs/probe/custom-probe) pour exécuter une sonde. Une sonde d'une version antérieure ne reçoit que des bases de données : mettez-la à jour pour qu'elle analyse un cluster de recherche.

Une chaîne de connexion PostgreSQL ou MySQL demande TLS et dit ce qui est vérifié, comme pour Observabilité des données : voir [TLS vers PostgreSQL, Redshift et MySQL](/docs/data-observability/connect#tls-vers-postgresql-redshift-et-mysql).

### La chaîne de connexion d'un cluster de recherche

Elasticsearch et OpenSearch n'ont pas de chaîne de connexion propre : OneUptime prend donc l'adresse du cluster, telle que curl l'atteint, avec un utilisateur en lecture seule dedans, ou une clé API Elasticsearch après elle, écrite `id:key` ou sous la valeur encodée que fournit Elasticsearch :

```text
https://reader:password@search.internal:9200
https://search.internal:9200?api_key=<id>:<key>
https://reader:password@search.internal:9200?verify_certificate=false
```

`verify_certificate=false` accepte un certificat qu'aucune autorité n'a signé, comme celui qu'Elasticsearch crée à son premier démarrage : ne l'utilisez que sur un réseau de confiance. Rien d'autre ne peut suivre l'adresse. Pour un cluster dont le certificat a été signé par votre propre autorité, donnez l'adresse en JSON, avec le certificat de cette autorité :

```json
{
  "url": "https://search.internal:9200",
  "username": "reader",
  "password": "password",
  "caCertificate": "-----BEGIN CERTIFICATE-----\n...\n-----END CERTIFICATE-----"
}
```

`apiKey` remplace `username` et `password`, et `"verifyCertificate": false` remplace le certificat.

Donnez à l'utilisateur un rôle qui peut lire et rien d'autre. Sur Elasticsearch :

```bash
curl -u elastic -X PUT "https://search.internal:9200/_security/role/oneuptime_reader" \
  -H "Content-Type: application/json" \
  -d '{"cluster":["monitor"],"indices":[{"names":["*"],"privileges":["read","view_index_metadata","monitor"]}]}'
```

Sur OpenSearch, avec son plugin de sécurité :

```bash
curl -u admin -X PUT "https://search.internal:9200/_plugins/_security/api/roles/oneuptime_reader" \
  -H "Content-Type: application/json" \
  -d '{"cluster_permissions":["cluster_monitor"],"index_permissions":[{"index_patterns":["*"],"allowed_actions":["read","indices_monitor","indices:admin/mappings/get","indices:admin/data_stream/get"]}]}'
```

Donnez ensuite ce rôle, et seulement ce rôle, à un utilisateur. Restreignez `*` aux index à analyser.

### Ce que OneUptime vérifie sur un magasin de données que vous exploitez

Un magasin de données d'un compte cloud est contrôlé d'après les paramètres que tient son cloud. Un magasin de données que vous exploitez n'en a aucun que OneUptime puisse lire : un cluster Elasticsearch ou OpenSearch est donc contrôlé d'après ce qu'il répond à sa propre adresse. À chaque analyse du contenu, depuis l'endroit où l'analyse s'exécute, il est interrogé sans identifiants :

| Demandé | Ce que cela indique |
| --- | --- |
| Qui demande : `/_security/_authenticate` sur Elasticsearch, `/_plugins/_security/authinfo` sur OpenSearch | S'il demande des identifiants |
| Une recherche qui ne renvoie aucun document, seulement s'il y en a | Si quiconque l'atteint peut lire ses documents |
| Son adresse en HTTP simple, quand sa chaîne de connexion est en HTTPS | S'il accepte des connexions sans TLS |

Rien n'y est écrit : on ne peut donc pas demander à un cluster doté d'utilisateurs et de rôles si son utilisateur anonyme peut écrire, et cette ligne de sa **Configuration** indique **Impossible à vérifier**. Un cluster sans aucun contrôle d'accès accepte toutes les requêtes, les écritures aussi. Un cluster qui répond à n'importe qui échoue au contrôle [Quiconque y accède peut le lire sans identifiants](/docs/data-security/checks-and-issues#exposition).

L'endroit où l'analyse s'exécute décide de ce qu'on peut savoir d'autre. Les workers de OneUptime Cloud n'atteignent que des adresses sur Internet : un cluster qu'ils analysent est donc accessible depuis Internet, et son exposition le dit. Depuis une sonde, ou depuis un OneUptime que vous hébergez, l'analyse s'exécute à l'intérieur d'un réseau, et on ne peut pas savoir de là si Internet atteint le cluster : son exposition indique **Inconnu**, et sa **Vue d'ensemble** dit pourquoi. Son chiffrement au repos, ses sauvegardes et sa journalisation des accès sont ceux de ses serveurs, invisibles depuis son adresse, et ne sont pas contrôlés.

Une base de données que vous exploitez est échantillonnée, pas interrogée, et la façon dont on peut l'atteindre n'est pas contrôlée : son exposition indique **Impossible à vérifier**, comme celle d'un type que OneUptime n'échantillonne pas. Tant qu'un magasin de données n'a pas été contrôlé une première fois, son exposition indique **Pas encore vérifié** : un magasin qui attend son premier contrôle n'est jamais pris pour un magasin qu'on ne peut pas contrôler.

## Ce que conserve OneUptime

Pour chaque type de données trouvé à chaque emplacement - une colonne, un champ, un motif d'objet, un attribut de télémétrie - une détection conserve :

- combien de valeurs échantillonnées le contenaient, sur combien, et combien d'entre elles étaient des valeurs de test bien connues ;
- combien de valeurs différentes correspondaient, estimé à partir de hachages qui restent dans la mémoire du scanner et sont abandonnés avec l'analyse ;
- la confiance, et si le nom de l'emplacement désignait le type de données ;
- au plus trois échantillons masqués, masqués dans le scanner avant que quoi que ce soit n'en sorte.

Elle ne conserve jamais une valeur brute. Chaque sorte de valeur est masquée de façon qu'une personne puisse la reconnaître, jamais l'utiliser :

| Valeur | Échantillon masqué |
| --- | --- |
| Une adresse e-mail | `j***@e******.com` : la première lettre du nom et du domaine, et le libellé de premier niveau |
| Un numéro de carte | `**** **** **** 4242` : les quatre derniers chiffres, comme PCI DSS permet d'afficher une carte |
| Un secret | Ses quatre premiers et quatre derniers caractères quand il est long, ses deux premiers quand il est court, et seulement l'en-tête d'une clé privée |
| Une URL ou une chaîne de connexion | Tout sauf le mot de passe |
| Une adresse IP | Sa première partie, le réseau, le reste étant masqué |
| Une valeur trouvée par son nom | Son premier caractère, puis `****` |
| Un marquage de document | Le marquage tel qu'il est écrit, comme « Confidentiel » : il dit ce qu'est le document |
| Tout le reste | Ses deux à quatre derniers caractères, séparateurs conservés, comme `***-**-6789` |

Désactivez **Conserver les échantillons masqués** dans les paramètres du projet pour ne conserver que des comptages. Les échantillons de toutes les détections du projet sont alors supprimés, même dans les magasins de données qui ne sont plus analysés, et une analyse en cours n'en conserve aucun. Si vous le réactivez, une détection reçoit des échantillons dès la prochaine analyse de son magasin de données.

Les copies de données entre magasins de données sont trouvées par empreintes, pas par valeurs : 128 nombres de 16 bits pour chaque type de données, hachés avec une clé propre au projet (voir [Comment les empreintes restent privées](/docs/data-security/flows-access-residency#comment-les-empreintes-restent-privées)).

Une détection compte pour son magasin de données pendant 30 jours après la dernière analyse qui l'a vue, car un échantillon peut manquer ce qui s'y trouve encore. Si un magasin de données est analysé moins souvent que tous les 15 jours, ce que ses deux dernières analyses ont vu compte aussi. Un magasin de données qu'il faut plusieurs analyses pour lire en entier garde ses détections jusqu'à ce qu'il ait été lu en entier deux fois de plus sans elles. Une détection non vue depuis 90 jours est supprimée dès qu'elle ne compte plus. Un magasin de données conserve au plus 2 000 détections.

## Paramètres

Les paramètres de Sécurité des données forment un seul ensemble par projet, dans la section **Paramètres** du menu de Sécurité des données. Ils commencent avec ces valeurs par défaut :

| Paramètre | Par défaut | Ce qu'il fait |
| --- | --- | --- |
| **Contrôler la configuration** | Activé | Exécute les contrôles sur chaque magasin de données. Désactivé, aucun problème ne s'ouvre, ne change ni ne se ferme. |
| **Analyser le contenu** | Activé | Échantillonne le contenu des magasins de données là où l'autorisation de contenu a été accordée. |
| **Analyser la télémétrie** | Activé | Échantillonne les journaux, traces, métriques, exceptions, relectures et conversations IA du projet. |
| **Repérer les noms et les adresses postales** | Activé | Lit le texte libre à la recherche de noms de personnes et d'adresses postales, avec un petit modèle intégré au scanner. Ce n'est pas OneUptime AI, et le texte ne quitte jamais le scanner. Voir [Noms et adresses postales dans le texte libre](/docs/data-security/data-types#noms-et-adresses-postales-dans-le-texte-libre). |
| **Repérer les noms et les adresses postales dans la télémétrie** | Désactivé | L'analyse horaire de la télémétrie lit aussi avec le modèle les corps de journaux, les messages d'exception et les conversations IA, jusqu'à une minute par heure. Uniquement tant que le paramètre ci-dessus est activé. |
| **Conserver les échantillons masqués** | Activé | Conserve jusqu'à trois échantillons masqués avec chaque détection. Désactivé, ne conserve que des comptages. |
| **Ouvrir des dossiers de sécurité** | Activé | Ouvre un dossier de sécurité, regroupé par magasin de données, quand un problème s'ouvre comme Critique ou le devient. |
| **Déclencher des alertes** | Désactivé | Déclenche une alerte, qui prévient la personne d'astreinte, quand un problème s'ouvre comme Critique ou le devient. |
| **Gravité de l'alerte** | Vide | La gravité de ces alertes. Vide correspond à la plus élevée du projet. |
| **Déclarer des incidents** | Désactivé | Déclare un incident, que votre processus de gestion des incidents prend en charge, quand un problème s'ouvre comme Critique ou le devient. |
| **Gravité de l'incident** | Vide | La gravité de ces incidents. Vide correspond à la plus élevée du projet. |
| **Notifier les propriétaires** | Activé | Envoie un e-mail aux propriétaires d'un magasin de données quand un problème s'y ouvre. |
| **Objets par analyse** | 2 000 | Le nombre maximal d'objets que lit une analyse d'un bucket, de 10 à 50 000. |
| **Octets par objet** | 65 536 (64 Ko) | Le nombre maximal d'octets lus dans un objet, de 1 024 à 4 194 304. |
| **Octets par analyse** | 52 428 800 (50 Mo) | Le nombre maximal d'octets que lit au total une analyse de contenu, de 65 536 à 1 073 741 824. |
| **Lignes par table** | 1 000 | Le nombre maximal de lignes lues dans une table, de 10 à 100 000. Une analyse lit au plus 10 000 documents d'un index. |
| **Tables par analyse** | 200 | Le nombre maximal de tables que lit une analyse, de 1 à 5 000. |
| **Taille de l'échantillon de télémétrie** | 500 | Combien d'enregistrements récents de chaque service et de chaque signal lit une analyse de la télémétrie, de 10 à 10 000. |
| **Analyser toutes les (heures)** | 24 | La fréquence à laquelle le contenu d'un magasin de données est de nouveau échantillonné, de 1 à 720. |
| **Jamais sensible** | Vide | Des valeurs qui ne sont jamais des détections, comme votre propre adresse de support. |
| **Types de données désactivés** | Vide | Les types de données intégrés que les analyses du projet ne recherchent pas : les interrupteurs sous **Types de données intégrés**. |

## Dépannage

:::details Un magasin de données indique que son contenu n'a pas été analysé
L'analyse indique pourquoi : « L'analyse du contenu nécessite l'autorisation de contenu de la connexion, ou une chaîne de connexion pour un magasin de données que vous exploitez. » Réglez la connexion du magasin de données sur **Configuration et échantillons de contenu** et exécutez à nouveau sa commande, ou donnez une chaîne de connexion au magasin de données que vous exploitez. Vérifiez aussi que **Analyser le contenu** est activé pour le magasin de données et dans les paramètres du projet.
:::

:::details Un contrôle indique qu'il ne peut pas trancher
Un fait que le lecteur n'a pas pu lire - une autorisation que le rôle n'a pas, une API qui n'est pas activée - est inconnu, jamais deviné. Son contrôle signale qu'il ne peut pas trancher, et un problème qu'il a ouvert reste ouvert : personne ne peut conclure qu'un problème est corrigé parce que OneUptime n'a pas pu regarder. Les avertissements de la lecture de la configuration indiquent ce qu'elle n'a pas pu lire, tout comme la **Chronologie** du problème. Exécutez à nouveau la commande de la connexion pour accorder ce qui manque.
:::

:::details L'exposition d'un magasin de données indique Impossible à vérifier
OneUptime n'a aucun moyen de lire comment un magasin de données de ce type peut être atteint : une base de données que vous exploitez, ou un type qu'il n'échantillonne pas. Ce n'est pas un échec, et aucun problème ne s'ouvre pour cela. Ses **Paramètres** indiquent ce qui est vérifié sur lui, sous **Ce que vérifie OneUptime**. Un magasin de données dont l'exposition indique **Pas encore vérifié** est un magasin que OneUptime peut vérifier et n'a pas encore vérifié : un cluster de recherche avant sa première analyse du contenu, ou un magasin de données d'un compte cloud avant la première lecture de la configuration de sa connexion.
:::

:::details Aucun bucket S3 ni jeu de données BigQuery n'apparaît
Ils viennent de la lecture de la configuration, pas de l'inventaire cloud. Réglez la connexion sur **Configuration uniquement** ou au-dessus, et exécutez à nouveau sa commande.
:::

:::details Une analyse est marquée Partiellement réussi
Elle a atteint une limite avant de tout lire : les 8 minutes, **Octets par analyse** ou **Objets par analyse**, ou une requête que le cloud a refusée. Ses avertissements indiquent laquelle. L'analyse suivante reprend, en ignorant ce qui n'a pas changé, ou relevez la limite.
:::

## Prochaines étapes

:::cards
- [Types de données sensibles](/docs/data-security/data-types): Ce que le scanner recherche dans ce qu'il lit.
- [Contrôles et problèmes de Sécurité des données](/docs/data-security/checks-and-issues): Ce que l'on contrôle dans la lecture de la configuration.
- [Données sensibles dans la télémétrie](/docs/data-security/telemetry): Vos journaux, traces et conversations IA, qui ne demandent aucune configuration.
- [Connecter un compte cloud](/docs/telemetry/cloud-accounts): Connectez d'abord AWS, Azure ou Google Cloud.
:::
