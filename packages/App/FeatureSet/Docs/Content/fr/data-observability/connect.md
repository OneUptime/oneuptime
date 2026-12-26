# Connecter une base de données

Observabilité des données lit chaque base de données avec un compte qui ne lit que son catalogue : les tables et les vues qu'elle contient, leurs colonnes, leurs lignes et leur taille, et le moment où elles ont changé. Cette page indique le minimum dont chaque moteur a besoin, comment garder la chaîne de connexion dans votre réseau grâce à une sonde ou au Database Agent que vous exécutez déjà, et comment modifier, retirer ou supprimer une base de données par la suite.

## Avant de commencer

- **Un rôle qui peut connecter des bases de données** : Propriétaire du projet, Administrateur du projet ou Administrateur de la télémétrie.
- **Un compte en lecture seule**, créé avec les instructions ci-dessous. Les contrôles que vous ajouterez plus tard lisent des lignes des tables qu'ils contrôlent : n'accordez donc au compte `SELECT` sur ces tables qu'au moment où vous en ajoutez un.

## Choisir qui se connecte

Dans **Observabilité des données > Bases de données**, choisissez **Connecter une base de données**, puis :

- **OneUptime se connecte** : collez une chaîne de connexion. Elle est stockée chiffrée, utilisée uniquement par les workers de OneUptime, et n'est plus jamais affichée.
- **Une sonde de mon réseau se connecte** : choisissez l'une de vos sondes et indiquez la variable d'environnement de la sonde qui contient la chaîne de connexion, comme `ORDERS_DB_URL`. La chaîne de connexion ne quitte jamais votre réseau. Voir [Sondes personnalisées](/docs/probe/custom-probe).
- **Mon Database Agent se connecte** : choisissez le serveur de base de données à côté duquel son [Database Agent](/docs/telemetry/databases) s'exécute déjà, et indiquez la base de données à lire sur ce serveur (ou laissez le nom de la base de données vide sous MySQL et MariaDB pour surveiller toutes les bases de données que son compte peut lire). L'agent la lit avec des comptes de son propre environnement, si bien qu'aucun compte n'est enregistré dans OneUptime. Voir [Via un Database Agent](#via-un-database-agent).

Une base de données déjà connectée pour Sécurité des données est elle aussi surveillée, sans rien connecter, tout comme chaque jeu de données BigQuery trouvé par votre [connexion cloud](/docs/telemetry/cloud-accounts).

## Bases de données que vous pourriez connecter

**Bases de données que vous pourriez connecter**, sous **Bases de données**, liste ce que votre projet connaît déjà et que personne n'a connecté : les bases de données avec lesquelles vos traces communiquent, celles de vos comptes cloud, et celles que Database Monitoring surveille. **Connecter** démarre le formulaire à partir de ce que l'on sait de chacune, avec une chaîne de connexion à renseigner. **Masquer** l'empêche de revenir. Rien n'est lu tant que vous ne la connectez pas.

## Via un Database Agent

Un Database Agent atteint déjà son serveur de base de données et en envoie les métriques. Il peut aussi lire les bases de données PostgreSQL, MySQL et MariaDB de ce serveur pour Observabilité des données, une fois que son propriétaire l'active : ajoutez `ONEUPTIME_DATA_OBSERVABILITY=true` au `.env` de l'agent et exécutez `docker compose up -d`. D'ici là, l'agent est listé avec **Observabilité des données désactivée**, et une base de données connectée par son intermédiaire indique quoi faire.

OneUptime indique à l'agent quelle base de données lire (ou toutes les bases de données non système accessibles sur un serveur MySQL ou MariaDB lorsqu'aucune base n'est nommée) et quels contrôles sont dus, chacun avec son type, ainsi que la table et les colonnes qu'il lit. Il n'envoie jamais d'instruction ni de compte. L'agent construit lui-même chaque instruction, à partir des mêmes formes fixes qu'utilisent les collecteurs de OneUptime, et exécute chacune dans une transaction en lecture seule limitée à 30 secondes. Il n'exécute un contrôle que lorsque chaque table et chaque colonne qu'il nomme figurent dans le catalogue qu'il vient de lire, lie chaque valeur à laquelle le contrôle compare, et renvoie un nombre par contrôle, jamais une ligne. Les contrôles **SQL personnalisé** et **Lignes en échec** ne s'exécutent que là où le propriétaire de l'agent définit `ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL=true` ; ailleurs, ils le signalent, et tous les autres contrôles s'exécutent.

L'agent lit le catalogue avec `ONEUPTIME_DATA_OBSERVABILITY_DATABASE_USERNAME`, ou le compte du collecteur, et exécute les contrôles avec `ONEUPTIME_DATA_OBSERVABILITY_CHECKS_USERNAME`, ou le compte du catalogue : n'accordez à chacun que ce que les onglets ci-dessous listent pour lui. Le README de l'agent liste toutes les variables.

## Un compte en lecture seule, par moteur

:::tabs
@tab PostgreSQL
```sql
CREATE ROLE oneuptime_reader LOGIN PASSWORD '...';
GRANT CONNECT ON DATABASE orders TO oneuptime_reader;
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
```

Nécessite PostgreSQL 10 ou une version ultérieure. La chaîne de connexion : `postgres://oneuptime_reader:...@orders-db.internal:5432/orders?sslmode=require`. OneUptime lit `pg_class`, `pg_stat_user_tables` et `pg_attribute` : une table a changé quand ses compteurs d'insertions, de mises à jour ou de suppressions ont bougé, et a été lue quand ses compteurs de parcours ont bougé.
@tab MySQL and MariaDB
```sql
CREATE USER 'oneuptime_reader'@'%' IDENTIFIED BY '...';
GRANT SHOW VIEW, REFERENCES ON orders.* TO 'oneuptime_reader'@'%';
GRANT SELECT ON performance_schema.table_io_waits_summary_by_table TO 'oneuptime_reader'@'%';
```

Nécessite MySQL 5.7 ou une version ultérieure, ou MariaDB 10.1 ou une version ultérieure. `performance_schema` permet à OneUptime de voir les écritures et les lectures entre deux collectes ; sans lui, `information_schema.TABLES` indique tout de même quand chaque table a changé pour la dernière fois. Nommez une base de données pour ne surveiller qu'elle, ou omettez-la (et accordez les droits sur `*.*` au lieu de `orders.*`) pour surveiller toutes les bases de données que le compte peut lire, sauf celles du serveur.
@tab SQL Server
```sql
CREATE LOGIN oneuptime_reader WITH PASSWORD = '...';
CREATE USER oneuptime_reader FOR LOGIN oneuptime_reader;
GRANT VIEW DEFINITION TO oneuptime_reader;
GRANT VIEW DATABASE STATE TO oneuptime_reader;
```

`VIEW DATABASE STATE` permet à OneUptime de lire les tailles, les dernières mises à jour et les dernières lectures.
@tab Amazon Redshift
```sql
CREATE USER oneuptime_reader PASSWORD '...';
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
ALTER USER oneuptime_reader SYSLOG ACCESS UNRESTRICTED;
```

Connectez-vous avec une chaîne de connexion PostgreSQL vers le point de terminaison du cluster ou du groupe de travail, comme `postgres://oneuptime_reader:...@cluster.abc123.us-east-1.redshift.amazonaws.com:5439/dev?sslmode=require`. `SYSLOG ACCESS UNRESTRICTED` permet à OneUptime de lire le nombre de lignes et les tailles, les dernières écritures et lectures de chaque utilisateur, et le lignage tiré du journal des requêtes. Sans lui, un changement du nombre de lignes d'une table indique tout de même quand elle a changé.
@tab Snowflake
```sql
CREATE ROLE ONEUPTIME_READER;
GRANT USAGE ON DATABASE ANALYTICS TO ROLE ONEUPTIME_READER;
GRANT USAGE ON ALL SCHEMAS IN DATABASE ANALYTICS TO ROLE ONEUPTIME_READER;
GRANT REFERENCES ON ALL TABLES IN DATABASE ANALYTICS TO ROLE ONEUPTIME_READER;
GRANT USAGE ON WAREHOUSE CHECKS_WH TO ROLE ONEUPTIME_READER;
GRANT IMPORTED PRIVILEGES ON DATABASE SNOWFLAKE TO ROLE ONEUPTIME_READER;
CREATE USER ONEUPTIME_READER DEFAULT_ROLE = ONEUPTIME_READER RSA_PUBLIC_KEY = 'MIIBIjANBgkqh...';
GRANT ROLE ONEUPTIME_READER TO USER ONEUPTIME_READER;
```

Snowflake est lu via son API SQL avec une authentification par paire de clés. Connectez-vous avec du JSON :

```json
{ "account": "myorg-myaccount", "user": "ONEUPTIME_READER", "privateKey": "-----BEGIN PRIVATE KEY-----\n...\n-----END PRIVATE KEY-----", "database": "ANALYTICS", "warehouse": "CHECKS_WH", "role": "ONEUPTIME_READER" }
```

Le catalogue est lu avec `SHOW`, qui n'a besoin d'aucun entrepôt : la collecte ne coûte donc aucun crédit. Seuls les contrôles s'exécutent sur l'entrepôt, selon la planification que vous leur donnez.
@tab Google BigQuery
Chaque jeu de données trouvé par votre connexion cloud est surveillé avec le compte de service de cette connexion. Accordez-lui **BigQuery Metadata Viewer** et **BigQuery Job User** sur le projet pour lire le catalogue, **BigQuery Data Viewer** sur les tables que lisent vos contrôles, et **BigQuery Resource Viewer** pour le lignage tiré de ses jobs.

Chaque collecte lit la table `__TABLES__` du jeu de données (lignes, octets et dernière modification, sans frais) et sa vue `INFORMATION_SCHEMA.COLUMNS` (facturée au minimum de 10 Mo de BigQuery). Pour connecter un jeu de données sans connexion cloud, donnez du JSON avec une clé de compte de service :

```json
{ "projectId": "my-project", "dataset": "analytics", "location": "US", "serviceAccountJson": { "type": "service_account", "...": "..." } }
```
@tab ClickHouse
```sql
CREATE USER oneuptime_reader IDENTIFIED BY '...' SETTINGS readonly = 2;
GRANT SHOW TABLES, SHOW COLUMNS ON *.* TO oneuptime_reader;
GRANT SELECT ON system.parts TO oneuptime_reader;
GRANT SELECT ON system.part_log TO oneuptime_reader;
GRANT SELECT ON system.query_log TO oneuptime_reader;
```

ClickHouse est lu via son interface HTTP, sur le port 8443 avec TLS (ClickHouse Cloud) ou 8123 sans : `clickhouse://oneuptime_reader:...@abc123.us-east-1.aws.clickhouse.cloud:8443/analytics`. Indiquez une base de données pour ne surveiller qu'elle, ou omettez-la pour surveiller toutes les bases de données sauf celles du serveur lui-même. `system.parts` permet à OneUptime de voir chaque insertion (une fusion ne compte pas), `system.part_log`, là où le serveur le tient, donne l'heure de chaque insertion, et `system.query_log` donne les dernières lectures et le lignage une fois par heure. Chaque instruction s'exécute en lecture seule, si bien que même un compte qui pourrait écrire ne le peut pas.
@tab Databricks
```sql
GRANT USE CATALOG, BROWSE ON CATALOG main TO `oneuptime-reader`;
GRANT USE SCHEMA ON CATALOG main TO `oneuptime-reader`;
GRANT USE CATALOG ON CATALOG system TO `oneuptime-reader`;
GRANT USE SCHEMA, SELECT ON SCHEMA system.access TO `oneuptime-reader`;
```

Un catalogue Unity Catalog correspond à une base de données. Connectez-vous avec un principal de service, ou avec un jeton d'accès personnel passé comme `"token"` à la place de `clientId` et `clientSecret` :

```json
{ "host": "adb-1234567890123456.7.azuredatabricks.net", "clientId": "...", "clientSecret": "...", "catalog": "main", "warehouseId": "abc123def456" }
```

Le catalogue, ses colonnes et le dernier commit de chaque table Delta viennent de l'API REST d'Unity Catalog, sans entrepôt SQL : la collecte ne coûte donc aucune ressource de calcul. Les contrôles, ainsi que le lignage et les dernières lectures tirés de `system.access.table_lineage` une fois par heure, s'exécutent sur l'entrepôt SQL que vous indiquez ; accordez-y **Can use** au principal de service.
@tab Oracle
```sql
CREATE USER oneuptime_reader IDENTIFIED BY "...";
GRANT CREATE SESSION TO oneuptime_reader;
GRANT READ ON sales.orders TO oneuptime_reader;
GRANT SELECT_CATALOG_ROLE TO oneuptime_reader;
```

Nécessite Oracle Database 12.1 ou une version ultérieure. Oracle est lu par son propre protocole, sans client Oracle à installer : `oracle://oneuptime_reader:...@orders-db.internal:1521/ORCLPDB1`. L'utilisateur voit les tables qu'il peut lire : accordez `READ` sur chaque table à surveiller, ce qui lui permet de les interroger sans jamais les verrouiller ni les modifier. `SELECT_CATALOG_ROLE` permet à OneUptime de lire la taille de chaque table, et `ALL_TAB_MODIFICATIONS` donne les inserts, updates et deletes de chaque table depuis ses dernières statistiques, et quand elle a changé pour la dernière fois.
@tab Amazon Athena
Une base de données Glue est une base de données. Ses tables et vues, leurs colonnes et statistiques, et le dernier commit de chaque table Iceberg viennent de l'API du Glue Data Catalog, qui ne lit aucune donnée et ne coûte rien. Les contrôles s'exécutent comme des requêtes Athena dans le workgroup que vous indiquez. Connectez-vous avec les clés d'un utilisateur ou d'un rôle IAM autorisé à appeler `glue:GetDatabase` et `glue:GetTables` et, pour les contrôles, à exécuter des requêtes Athena dans le workgroup avec un accès en lecture aux données des tables :

```json
{ "region": "us-east-1", "accessKeyId": "AKIA...", "secretAccessKey": "...", "database": "analytics", "workgroup": "primary", "outputLocation": "s3://acme-athena-results/oneuptime/" }
```
@tab MongoDB
```javascript
use admin
db.createUser({
  user: "oneuptime_reader",
  pwd: "...",
  roles: [{ role: "readAnyDatabase", db: "admin" }]
})
```

Nécessite MongoDB 4.4 ou une version ultérieure. MongoDB est lu par son propre pilote : `mongodb+srv://oneuptime_reader:...@cluster0.example.mongodb.net/`, ou `mongodb://` avec les hôtes d'un replica set. Une base nommée dans le chemin est la seule surveillée ; sans elle, chaque base que l'utilisateur peut lire est surveillée, et `{ role: "read", db: "orders" }` à la place de `readAnyDatabase` le limite à une seule. Les documents, la taille et les écritures de chaque collection viennent de `$collStats`, et le moment où elle a reçu son dernier document, de son `_id` le plus récent. Ses champs viennent du schéma JSON de son validateur, ou sinon des noms et types des champs de ses 100 documents les plus récents, calculés dans la base pour qu'aucune valeur n'en sorte. Les documents sont lus sur un secondaire quand il y en a un, et un contrôle personnalisé est un pipeline d'agrégation, en JSON.
@tab Microsoft Dataverse
OneUptime se connecte à l'environnement en tant qu'application. Inscrivez-en une dans Microsoft Entra ID et donnez-lui un secret client. Ajoutez-la ensuite à l'environnement en tant qu'utilisateur d'application : dans le Power Platform admin center, ouvrez l'environnement, puis **Settings** > **Users + permissions** > **Application users** > **New app user**. Donnez-lui un rôle de sécurité qui peut lire les tables que vous surveillez.

Connectez-vous avec du JSON :

```json
{ "environmentUrl": "https://contoso.crm.dynamics.com", "tenantId": "72f988bf-86f1-41af-91ab-2d7cd011db47", "clientId": "11111111-2222-3333-4444-555555555555", "clientSecret": "..." }
```

Ou avec une chaîne de connexion Dataverse, au format qu'acceptent ses SDK : `AuthType=ClientSecret;Url=https://contoso.crm.dynamics.com;ClientId=...;ClientSecret=...`. Omettez le locataire, et l'environnement indique celui dans lequel il se trouve.

Un environnement contient des centaines de tables qui lui sont propres, si bien que seules celles-ci sont surveillées : les principales tables métier (`account`, `contact`, `lead`, `opportunity`, `quote`, `salesorder`, `invoice`, `product`, `incident`, `email`, `phonecall`, `appointment`, `task` et `annotation`) et vos propres tables personnalisées. Les tables des applications de Microsoft, dont les noms commencent par `msdyn_`, `adx_` ou un autre préfixe `ms`, sont écartées. Indiquez toute autre table par son nom logique pour la surveiller aussi : `"tables": ["msdyn_workorder", "systemuser"]`.

Toutes les cinq minutes, la Web API donne la définition de chaque table, ses lignes et son `modifiedon` le plus récent, c'est-à-dire quand elle a changé pour la dernière fois. Les lignes viennent du décompte que Dataverse fait une fois par jour : elles ont donc jusqu'à un jour de retard. Les colonnes sont lues une fois par heure. Chaque collecte fait deux requêtes, plus une par table surveillée, qui comptent dans la limite de l'application de 6 000 requêtes en cinq minutes. Une requête qui échoue un instant chez Dataverse, ou pour laquelle Dataverse demande d'attendre quelques secondes, est renvoyée, deux fois au plus ; quand il demande d'attendre plus longtemps, les lectures restantes attendent la collecte suivante. Une table que Dataverse ne peut pas lire est écartée individuellement, avec le code et le message d'erreur propres à Dataverse, et ignorée jusqu'à sa prochaine tentative : au bout d'une heure, puis de deux heures, puis de quatre, jusqu'à un jour. La page de la base de données liste les tables ignorées sous **Tables ignorées**. **Collecter maintenant** les redemande toutes immédiatement, tout comme une modification des tables de l'environnement ou de l'application qui les lit. Excluez une table pour ne plus la lire.

Les contrôles s'exécutent comme du SQL en lecture seule sur le point de terminaison TDS de l'environnement, sur le port 1433 ou 5558, en se connectant avec la même application. Ce point de terminaison est activé sauf si un administrateur l'a désactivé. Là où le contrôle d'accès au niveau de l'utilisateur est activé pour lui, le rôle de l'application a besoin du privilège **Allow user to access TDS endpoint**. Son SQL n'a ni expressions régulières, ni `WITH`, ni échantillon, si bien qu'un contrôle y lit chaque ligne.
:::

## TLS vers PostgreSQL, Redshift et MySQL

La chaîne de connexion dit si OneUptime utilise TLS, et ce qu'il vérifie. Partout où une chaîne PostgreSQL ou Redshift demande TLS, OneUptime vérifie le certificat et l'hôte qu'il nomme : `sslmode=require` est donc aussi strict que `sslmode=verify-full`, contrairement à `psql`.

| PostgreSQL et Redshift | MySQL et MariaDB | Ce que cela fait |
| --- | --- | --- |
| `sslmode=require`, `sslmode=verify-ca` ou `sslmode=verify-full` | `ssl-mode=VERIFY_IDENTITY` | Se connecte avec TLS, et seulement à une base de données dont le certificat est de confiance et nomme l'hôte de la chaîne de connexion. |
| | `ssl-mode=VERIFY_CA` avec `ssl-ca` | Se connecte avec TLS, et seulement à une base de données dont le certificat est signé par l'autorité de `ssl-ca`, quel que soit l'hôte qu'il nomme. |
| `sslmode=no-verify` | `ssl-mode=REQUIRED` | Se connecte avec TLS et accepte n'importe quel certificat. Quelqu'un entre OneUptime et la base de données pourrait lire le mot de passe et les données : ne l'utilisez que sur un réseau de confiance. |
| `sslmode=disable` | `ssl-mode=DISABLED` | Se connecte sans TLS. |
| Aucun de ceux-ci | Aucun de ceux-ci | Utilise TLS là où la base de données le propose, avec n'importe quel certificat, et se connecte sinon sans TLS. |

Un certificat est de confiance quand une autorité de certification publique l'a signé. Pour un certificat signé par votre propre autorité, connectez-vous par une sonde et nommez le fichier qui contient le certificat de l'autorité, par son chemin sur la sonde : ajoutez `sslrootcert=/path/to/ca.pem` à une chaîne PostgreSQL ou Redshift, ou `ssl-ca=/path/to/ca.pem` à une chaîne MySQL. Si vous faites tourner OneUptime vous-même, vous pouvez à la place [faire confiance à votre propre autorité de certification](/docs/self-hosted/private-network-access#faire-confiance-à-votre-propre-autorité-de-certification) pour toutes les connexions à la fois.

## Ce qui est lu, et à quelle fréquence

| Quoi | Quand |
| --- | --- |
| Tables, vues, colonnes, lignes, taille et dernière modification | Toutes les cinq minutes |
| Contrôles | Toutes les 15 minutes, toutes les heures, toutes les 6 heures ou tous les jours, selon chacun |
| Lignage et dernières lectures tirés de l'historique des requêtes | Une fois par heure, en remontant jusqu'à la dernière lecture |

Chaque instruction s'exécute en lecture seule, avec un délai d'expiration d'instruction et de verrou là où le moteur en dispose. Une requête que Snowflake, Databricks, BigQuery, Athena, ClickHouse ou Dataverse refuse ou fait échouer un instant, avec un 429, un 503 ou une réponse propre au service indiquant qu'il est trop occupé, est renvoyée, deux fois au plus et dans la limite d'une minute d'attente par collecte, et jamais d'une manière qui pourrait exécuter une instruction deux fois. La chaîne de connexion n'est jamais journalisée et elle est retirée de chaque message d'erreur. Une statistique que le compte n'a pas le droit de lire est omise, avec un avertissement sur la base de données, et ne fait jamais échouer la collecte. Les connexions vers des adresses privées sont refusées sur OneUptime Cloud : utilisez une sonde.

## Gérer une base de données

Chaque base de données a une page **Paramètres** : choisissez **Paramètres** sur sa ligne sous **Bases de données**, ou dans son menu.

- **Modifier les détails** la renomme. Sécurité des données affiche le même nom.
- **Modifier la connexion** lui donne un nouveau compte, une autre sonde ou un Database Agent. Une chaîne de connexion enregistrée n'est plus jamais affichée : laissez le champ vide pour la conserver. Passer une base de données à un Database Agent supprime sa chaîne de connexion enregistrée, sauf si Sécurité des données s'en sert pour échantillonner le contenu de la base.
- **Arrêter la surveillance**, dans sa **Vue d'ensemble**, cesse de la lire pendant un temps et conserve ses tables et leur historique. **Surveiller à nouveau** reprend la lecture. Jusqu'à ce qu'elle soit relue, ses tables affichent **Non surveillée** à la place de leur fraîcheur : aucune n'est dite en retard, et un produit de données est jugé sur ses autres tables.
- **Retirer de l'Observabilité des données** cesse de la lire et oublie ses tables, leurs contrôles et leur historique. Sécurité des données conserve la base de données, sa connexion et ce que ses analyses ont trouvé, et elle est de nouveau proposée sous **Bases de données que vous pourriez connecter**.
- **Supprimer la base de données** la supprime de OneUptime, avec ce qu'Observabilité des données et Sécurité des données en conservent. La confirmation liste d'abord ce qui disparaît.

Une base de données ici est aussi un magasin de données de Sécurité des données. Tant que Sécurité des données s'appuie sur elle (elle a trouvé la base de données, quelqu'un l'y a ajoutée, ou elle contient des détections, des problèmes, des analyses, des propriétaires ou un registre des traitements qui la concernent), seule une personne autorisée à supprimer les magasins de données de Sécurité des données peut la supprimer, et seule une personne autorisée à les modifier peut changer la connexion avec laquelle Sécurité des données échantillonne le contenu. Les paramètres l'indiquent à côté du bouton concerné. Les moniteurs qui surveillent une base de données sont conservés quand elle disparaît : supprimez-les dans **Moniteurs**.

## Réplicas en lecture

Un réplica en lecture PostgreSQL ou SQL Server ne fait pas avancer ses compteurs d'écriture, si bien qu'une table peut y sembler inchangée alors qu'elle change. OneUptime voit que c'est un réplica, écarte les compteurs, le signale sur la base de données, et se rabat sur la taille et les lignes de la table. Connectez le primaire quand vous le pouvez, ou nommez une [colonne de fraîcheur](/docs/data-observability/table-health) pour les tables qui comptent.

## Chemins de stockage

Tout ce sur quoi vous comptez n'est pas dans une base de données. Un export qui arrive chaque nuit dans un bucket est aussi en retard, ou aussi court, que n'importe quelle table. Sous **Chemins de stockage**, choisissez **Modifier les chemins** pour un bucket trouvé par votre [connexion cloud](/docs/telemetry/cloud-accounts), sur Amazon S3, Google Cloud Storage ou un compte de stockage Azure, et nommez les chemins qui comptent, un par ligne. Sur Azure, commencez chacun par le nom de son conteneur.

Chaque chemin apparaît alors sous **Tables** : son objet le plus récent est sa dernière modification, ses objets sont ses lignes, et leur taille est sa taille, et les mêmes alertes s'appliquent. Seuls les noms, tailles et heures sont lus, jamais un objet. Un chemin qui contient plus de 10000 objets n'a ni nombre exact, ni taille exacte, ni objet le plus récent exact, et le signale : nommez-en un plus étroit.

## Dépannage

- **La base de données affiche le statut Database Agent non prêt.** L'agent ne peut pas la lire pour l'instant, et la page de la base de données indique pourquoi : son serveur n'a aucun Database Agent connecté, ou l'agent est désactivé pour Observabilité des données (`ONEUPTIME_DATA_OBSERVABILITY=true` l'active), ne s'est pas manifesté, est trop ancien (exécutez de nouveau son `install.sh`), ou se trouve sur un serveur qui n'est ni PostgreSQL ni MySQL.
- **La base de données affiche le statut Échec.** Son message indique pourquoi : un hôte que OneUptime ne peut pas joindre, un compte refusé, un mode TLS que le serveur n'accepte pas. Pour une base de données à l'intérieur de votre réseau, connectez-la via une sonde. Pour Snowflake, Databricks, BigQuery, Athena, ClickHouse et Dataverse, ce message indique ce qui était en cours de lecture, le code et le message d'erreur propres au service, et l'identifiant de demande ou de requête que son support peut retracer, quand le service en fournit un. **Collecter maintenant** réessaie immédiatement, et la page en affiche le résultat.
- **Les tables n'affichent aucune dernière modification.** Le compte ne peut pas lire les statistiques du moteur : accordez ce que liste l'onglet de votre moteur, ou attendez que les lignes d'une table aient changé deux fois.
- **Une table manque.** Elle se trouve dans un schéma que le compte ne peut pas utiliser, ou elle est exclue sur la base de données. Accordez `USAGE` sur son schéma, ou supprimez l'exclusion.
- **Une table MySQL n'a aucune colonne.** Le compte a besoin de `REFERENCES`, comme ci-dessus : il montre les colonnes d'une table sans donner aucune lecture de ses lignes.
- **Un environnement Dataverse indique qu'il a refusé l'application.** Ajoutez l'application à l'environnement en tant qu'utilisateur d'application, avec un rôle de sécurité qui peut lire les tables, comme dans l'onglet Microsoft Dataverse.
- **Une table Dataverse est ignorée.** Dataverse n'a pas pu la lire, et **Tables ignorées**, sur la page de la base de données, indique pourquoi, dans les termes mêmes de Dataverse. Si le rôle de sécurité de l'application n'a pas le droit de lire la table, donnez-lui l'accès en lecture, puis choisissez **Collecter maintenant** : toutes les tables ignorées sont redemandées immédiatement.
- **Une table Dataverse manque.** Seules les principales tables métier et vos propres tables personnalisées sont surveillées. Indiquez-la dans `tables`, par son nom logique.

## Prochaines étapes

:::cards
- [Santé des tables](/docs/data-observability/table-health): Ce que chaque collecte apprend sur chaque table, et les alertes qu'elle recommande.
- [Contrôles et rapprochements](/docs/data-observability/checks): Des règles sur ce que contient une table.
:::
