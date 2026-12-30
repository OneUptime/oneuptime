# Conformité de Sécurité des données

Sécurité des données note neuf référentiels d'après ce que ses analyses ont trouvé. Chaque référentiel couvre les magasins de données dont traitent ses règles - le RGPD les magasins de données qui contiennent des données personnelles, PCI DSS ceux où des données de carte ont été trouvées, SOC 2 tous les magasins de données - et chacune de ses exigences est satisfaite ou en échec selon les contrôles qui en sont la preuve. **Sécurité des données → Conformité** montre le score de chaque référentiel, combien de magasins de données il couvre, et chaque exigence avec le nombre de problèmes ouverts qui la mettent en échec. Chaque ressource qui contient des magasins de données - un cluster Kubernetes, un hôte Docker ou Podman, une base de données, un service ou une ressource cloud - a sa propre page de ce type, où vous pouvez désactiver ce qui ne la concerne pas. Un score est une preuve pour un audit, pas un certificat : il dit ce que OneUptime peut voir des magasins de données qu'il lit.

:::cards
- [Les référentiels](#les-référentiels): Les neuf, et les magasins de données que couvre chacun.
- [Comment un référentiel est noté](#comment-un-référentiel-est-noté): Exigences satisfaites, en échec et non évaluées.
- [Sur la page d'une ressource](#sur-la-page-dune-ressource): La conformité d'un cluster, d'un hôte, d'une base de données, d'un service ou d'une ressource cloud, et ce qui y est désactivé.
- [Les exigences et leurs contrôles](#les-exigences-et-leurs-contrôles): Chaque exigence, et les contrôles qui en sont la preuve.
- [Registre des traitements](#registre-des-traitements): L'article 30 du RGPD, rédigé à partir de vos magasins de données, avec les brouillons de OneUptime AI à confirmer.
- [Analyses d'impact](#analyses-dimpact): Une analyse d'impact relative à la protection des données pour chaque magasin de données qui en a besoin.
- [Preuves d'audit](#preuves-daudit): Ce qu'un auditeur lit sous chaque exigence, exporté avec votre registre et l'historique des problèmes.
:::

## Les référentiels

| Référentiel | Nom complet | Magasins de données concernés |
| --- | --- | --- |
| RGPD | Règlement général sur la protection des données de l'UE | Les magasins de données qui contiennent des données personnelles. |
| CCPA | California Consumer Privacy Act, tel que modifié par le CPRA | Les magasins de données qui contiennent des informations personnelles. |
| HIPAA | Règle de sécurité de HIPAA | Les magasins de données qui contiennent des données de santé. |
| PCI DSS | PCI DSS v4.0 | Les magasins de données où des numéros de carte ont été trouvés. |
| SOC 2 | Trust Services Criteria de SOC 2 | Chaque magasin de données. |
| ISO 27001 | ISO/IEC 27001:2022 | Chaque magasin de données. |
| NIST CSF | NIST Cybersecurity Framework 2.0 | Chaque magasin de données. |
| LGPD | Loi générale sur la protection des données du Brésil | Les magasins de données qui contiennent des données personnelles de personnes situées au Brésil. |
| DPDP | Loi indienne de 2023 sur la protection des données personnelles numériques | Les magasins de données qui contiennent des données personnelles de personnes situées en Inde. |

## Quels magasins de données couvre un référentiel

Le périmètre d'un magasin de données vient des données qui y ont été trouvées, donc il change à mesure que les analyses en trouvent davantage :

- **SOC 2, ISO 27001 et NIST CSF** sont des référentiels de sécurité : ils couvrent chaque magasin de données, quoi qu'il contienne.
- **RGPD, CCPA, HIPAA et PCI DSS** couvrent les magasins de données qui contiennent un type de données qu'ils protègent. Les données personnelles font entrer le RGPD et le CCPA, les données de santé aussi HIPAA, et les numéros de carte, les codes de sécurité de carte et les dates d'expiration de carte PCI DSS. Un magasin de données qui ne contient que des secrets ou des documents d'entreprise n'entre dans aucun d'eux.
- **LGPD et DPDP** sont des lois propres à des pays : elles couvrent les magasins de données contenant des données personnelles de personnes situées au Brésil ou en Inde, déduites de types de données propres à ce pays, comme un CPF brésilien ou un numéro Aadhaar indien.

[Types de données sensibles](/docs/data-security/data-types#types-de-données-intégrés) liste chaque type de données, avec son pays.

## Comment un référentiel est noté

```mermaid title="Comment une exigence est tranchée"
flowchart TB
    start["Une exigence du<br/>référentiel"] --> evaluated{"Ses contrôles peuvent-ils<br/>juger un magasin concerné ?"}
    evaluated -->|"Non"| none["Non évaluée"]
    evaluated -->|"Oui"| open{"Un problème ouvert de<br/>ses contrôles porte-t-il sur<br/>un magasin concerné ?"}
    open -->|"Oui"| failing["En échec"]
    open -->|"Non"| passing["Satisfaite"]
```

- **Une exigence est satisfaite** quand aucun problème ouvert des contrôles qui lui sont associés ne porte sur un magasin de données du périmètre du référentiel, et **en échec** quand il y en a un.
- **Elle n'est pas évaluée** tant qu'aucun magasin de données du périmètre n'a eu sa configuration lue ou son contenu analysé, ou tant qu'aucun de ses contrôles ne peut trancher pour ceux qui l'ont été. L'article 5(1)(e) du RGPD, limitation de la conservation, n'est pas évalué tant qu'aucun de vos services n'a été vu utiliser un magasin de données du périmètre.
- **Deux exigences sont satisfaites par Sécurité des données elle-même** : l'article 30 du RGPD, registre des activités de traitement, et ISO 27001 A.5.12, classification des informations. Elles sont satisfaites dès que chaque magasin de données du périmètre a été lu ou analysé, et en échec tant que l'un ne l'a pas été.
- **Elle est désactivée** quand chaque magasin de données du périmètre appartient à une ressource qui a désactivé l'exigence (voir [Sur la page d'une ressource](#sur-la-page-dune-ressource)).
- **Le score** est la part des exigences évaluées d'un référentiel qui sont satisfaites, en pourcentage entier : une exigence désactivée ne compte ni pour ni contre. Un référentiel dont rien n'est évalué n'a pas de score.

Seuls les problèmes ouverts comptent. Un problème dont le risque est accepté, ou qui n'est pas un problème, ne met pas ses exigences en échec : un risque accepté est donc une décision que votre audit peut voir sur le problème, avec qui l'a accepté, pourquoi et jusqu'à quand.

## Sur la page d'une ressource

Le menu d'une ressource a une section **Sécurité**, repliée jusqu'à ce que vous l'ouvriez, dès que la ressource contient un magasin de données que Sécurité des données connaît, dans un projet qui utilise Sécurité des données et pour quiconque peut lire les magasins de données :

| Ressource | Ses magasins de données |
| --- | --- |
| Cluster Kubernetes | Les bases de données qui s'y exécutent |
| Hôte Docker ou Podman | Les bases de données qui s'y exécutent |
| Base de données | La base de données elle-même |
| Service | Sa télémétrie : les journaux, traces et exceptions qu'il envoie |
| Ressource cloud | La ressource elle-même : un bucket, une base de données ou un entrepôt de données |

- **Sécurité des données** liste ces magasins de données, les plus risqués d'abord, et les problèmes ouverts qui portent sur eux. Chacun s'ouvre dans Sécurité des données, où il est traité.
- **Conformité** note les référentiels pour ces seuls magasins de données. Les référentiels que leurs données font entrer dans le périmètre viennent en premier ; ceux qui sont désactivés, et ceux pour lesquels aucun de ces magasins de données ne contient de données, sont repliés en dessous.

Chaque référentiel a un interrupteur, **S'applique ici**, et chacune de ses exigences aussi. En désactiver un exclut de ce référentiel, ou de cette exigence, les magasins de données de la ressource, sur la page de la ressource comme sur **Sécurité des données → Conformité**, qui indique combien de magasins de données ont été exclus par leurs ressources. Le réactiver les y fait revenir. Chaque interrupteur s'enregistre aussitôt, et chaque modification est conservée dans les [Journaux d'audit](/docs/configuration/audit-logs) du projet.

En désactiver un pose ensuite, juste en dessous, la question **Pourquoi cela ne s'applique-t-il pas ici ?** Le motif est facultatif : écrivez-en un court et choisissez **Enregistrer le motif**, ou **Pas maintenant** pour vous en passer. Dès lors, on y lit qui l'a désactivé et quand, ainsi que le motif, avec **Ajouter un motif** ou **Modifier le motif** pour l'écrire ou le modifier plus tard. Comme l'interrupteur, le motif est conservé dans le journal d'audit.

**Sécurité des données → Conformité** en dit autant pour chaque ressource. Un référentiel sélectionné liste, sous **Désactivé pour tout le référentiel**, les ressources qui l'ont entièrement désactivé, et chaque exigence nomme, sous son statut, les ressources qui ont désactivé cette exigence : chacune reliée à sa propre page Conformité, avec qui l'a désactivé, quand et pourquoi. Son bouton **Exporter en CSV** les place dans une colonne `Turned Off On`, et **Exporter en JSON** dans une liste `turnedOff`.

Un magasin de données suit les interrupteurs d'une seule ressource. Une base de données qui s'exécute sur un cluster Kubernetes, ou sur un hôte Docker ou Podman, suit ceux de ce cluster ou de cet hôte : désactivez un référentiel pour le cluster, et il est désactivé pour chaque base de données qui s'y exécute. La page Conformité propre à la base de données l'indique et renvoie vers celle du cluster ou de l'hôte, avec ses interrupteurs verrouillés.

Les Membres de la sécurité, Administrateurs de la sécurité, Administrateurs du projet et Propriétaires du projet peuvent activer et désactiver les référentiels et les exigences, comme ils peuvent ajuster un contrôle. Les Lecteurs de la sécurité voient ce qui est désactivé, et pourquoi.

## Les exigences et leurs contrôles

### RGPD

| Exigence | Ce qu'elle demande | Contrôles |
| --- | --- | --- |
| Art. 5(1)(c) | Minimisation des données | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Art. 5(1)(e) | Limitation de la conservation | `stale-sensitive-data` |
| Art. 25 | Protection des données dès la conception et par défaut | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Art. 28 | Sous-traitants | `sensitive-data-to-ai` |
| Art. 30 | Registre des activités de traitement | Satisfaite par Sécurité des données elle-même |
| Art. 32 | Sécurité du traitement | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `encryption-in-transit-not-enforced`, `weak-tls`, `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable`, `access-not-logged`, `shared-key-access`, `object-acls-enabled`, `many-readers`, `unused-access`, `secrets-stored`, `plaintext-passwords`, `secrets-in-telemetry` |
| Arts. 44-49 | Transferts vers des pays tiers | `residency-violation` |

### CCPA

| Exigence | Ce qu'elle demande | Contrôles |
| --- | --- | --- |
| 1798.100(c) | Une collecte limitée à ce qui est nécessaire | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| 1798.150 | Des procédures de sécurité raisonnables | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |

### HIPAA

| Exigence | Ce qu'elle demande | Contrôles |
| --- | --- | --- |
| 164.308(a)(4) | Gestion de l'accès aux informations | `unused-access` |
| 164.308(a)(7) | Plan d'urgence | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| 164.312(a)(1) | Contrôle d'accès | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| 164.312(a)(2)(iv) | Chiffrement et déchiffrement | `not-encrypted-at-rest`, `no-customer-managed-key` |
| 164.312(b) | Contrôles d'audit | `access-not-logged` |
| 164.312(e)(1) | Sécurité des transmissions | `encryption-in-transit-not-enforced`, `weak-tls` |

### PCI DSS

| Exigence | Ce qu'elle demande | Contrôles |
| --- | --- | --- |
| 3.3.1 | Les données d'authentification sensibles ne sont pas conservées après l'autorisation | `card-security-codes-stored` |
| 3.4.1 | Les numéros de carte sont masqués à l'affichage | `card-numbers-readable`, `sensitive-data-in-telemetry` |
| 3.5.1 | Les numéros de carte sont illisibles partout où ils sont stockés | `not-encrypted-at-rest`, `no-customer-managed-key`, `card-numbers-readable` |
| 4.2.1 | Une cryptographie forte protège les données de carte en transit | `encryption-in-transit-not-enforced`, `weak-tls` |
| 7.2 | L'accès est défini et attribué selon le besoin | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| 7.2.4 | Les comptes et leurs accès sont revus | `unused-access` |
| 8.3.2 | Les facteurs d'authentification sont illisibles lorsqu'ils sont stockés | `plaintext-passwords` |
| 10.2 | Les journaux d'audit enregistrent l'accès aux données de carte | `access-not-logged` |

### SOC 2

| Exigence | Ce qu'elle demande | Contrôles |
| --- | --- | --- |
| A1.2 | Sauvegarde et restauration | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| CC6.1 | Sécurité des accès logiques | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `shared-key-access`, `object-acls-enabled`, `many-readers`, `secrets-stored`, `plaintext-passwords`, `secrets-in-telemetry` |
| CC6.2 | L'accès est retiré quand il n'est plus nécessaire | `unused-access` |
| CC6.7 | Transmission des informations | `encryption-in-transit-not-enforced`, `weak-tls` |
| CC7.2 | Surveillance des composants du système | `access-not-logged` |

### ISO 27001

| Exigence | Ce qu'elle demande | Contrôles |
| --- | --- | --- |
| A.5.9 | Inventaire des informations et autres actifs associés | `no-owner` |
| A.5.12 | Classification des informations | Satisfaite par Sécurité des données elle-même |
| A.5.15 | Contrôle d'accès | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| A.5.18 | Droits d'accès | `unused-access` |
| A.5.34 | Protection de la vie privée et des données à caractère personnel | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| A.8.11 | Masquage des données | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| A.8.12 | Prévention de la fuite de données | `secrets-stored`, `secrets-in-telemetry` |
| A.8.13 | Sauvegarde des informations | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| A.8.15 | Journalisation | `access-not-logged` |
| A.8.24 | Utilisation de la cryptographie | `not-encrypted-at-rest`, `no-customer-managed-key`, `encryption-in-transit-not-enforced`, `weak-tls`, `plaintext-passwords` |

### NIST CSF

| Exigence | Ce qu'elle demande | Contrôles |
| --- | --- | --- |
| ID.AM-07 | Des inventaires des données et des métadonnées sont tenus à jour | `no-owner` |
| PR.AA-05 | Les autorisations d'accès sont gérées | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers`, `unused-access` |
| PR.DS-01 | Les données au repos sont protégées | `not-encrypted-at-rest`, `no-customer-managed-key`, `secrets-stored`, `secrets-in-telemetry` |
| PR.DS-02 | Les données en transit sont protégées | `encryption-in-transit-not-enforced`, `weak-tls` |
| PR.DS-11 | Des sauvegardes des données sont conservées et testées | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| DE.CM-09 | Les données et leur utilisation sont surveillées | `access-not-logged` |

### LGPD

| Exigence | Ce qu'elle demande | Contrôles |
| --- | --- | --- |
| Art. 6 | Nécessité et limitation des finalités | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Art. 33 | Transfert international de données | `residency-violation` |
| Art. 46 | Mesures de sécurité | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `shared-key-access`, `object-acls-enabled`, `many-readers` |

### DPDP

| Exigence | Ce qu'elle demande | Contrôles |
| --- | --- | --- |
| Sec. 8(5) | Des garanties de sécurité raisonnables | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| Sec. 8(7) | L'effacement une fois la finalité atteinte | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Sec. 16 | Le transfert hors de l'Inde | `residency-violation` |

## Registre des traitements

L'article 30 du RGPD vous demande de tenir un registre de vos activités de traitement. Sécurité des données rédige la partie qui porte sur l'endroit où sont conservées les données personnelles : une ligne pour chaque magasin de données qui contient des données personnelles. C'est la carte **Registre des traitements** à la fin de **Sécurité des données → Conformité**, avec **Exporter en CSV** et **Exporter en JSON**.

| Colonne | D'où elle vient |
| --- | --- |
| Magasin de données, type, fournisseur et région | La découverte |
| Environnement | Les étiquettes ou le nom du magasin de données, ou ce que vous avez réglé |
| Sensibilité, catégories et types de données | Ce que les analyses ont trouvé, ou la sensibilité que vous avez réglée |
| Propriétaires | Les propriétaires du magasin de données : des personnes et les membres de ses équipes |
| Finalité | Ce que vous écrivez ou confirmez dans la **Finalité** du magasin de données : pourquoi il contient des données personnelles. OneUptime la renseigne pour les magasins de données qu'il conserve pour votre sécurité |
| Conservation | Ce que vous écrivez ou confirmez dans la **Conservation** du magasin de données : combien de temps les données y sont conservées. OneUptime la renseigne pour les magasins de données qu'il conserve pour votre sécurité, et pour la télémétrie d'un service à partir de la conservation de la télémétrie de votre projet |
| Qui peut lire | Qui peut lire un magasin de données que OneUptime conserve pour votre sécurité |
| Référentiels | Les référentiels que ses types de données font entrer dans le périmètre |
| Déclaré par | OneUptime, pour les magasins de données qu'il conserve pour votre sécurité |
| Base légale | Ce que vous écrivez ou confirmez : la base légale du magasin de données au titre de l'article 6 du RGPD, parmi le consentement, le contrat, l'obligation légale, les intérêts vitaux, la mission d'intérêt public et les intérêts légitimes. Les intérêts légitimes pour les magasins de données que OneUptime conserve pour votre sécurité |
| Personnes concernées | Ce que vous écrivez ou confirmez : les personnes sur lesquelles portent les données du magasin, par exemple des clients, des utilisateurs, des employés ou des patients |
| Destinataires | Déduits des flux de données du magasin : les hôtes extérieurs et les fournisseurs d'IA auxquels ses données sont envoyées, et les magasins de données qui en détiennent une copie |
| Transferts | Déduits de la région du magasin de données, des régions vers lesquelles son cloud le copie et des régions de ses copies, comparées aux pays où se trouvent les personnes concernées : chaque transfert hors de ces pays, ou la raison pour laquelle il n'est pas connu |
| Analyse d'impact | Si le magasin de données a besoin d'une analyse d'impact relative à la protection des données, et où elle en est : non requise, requise, rédigée ou modifiée |
| En attente de revue | Les champs dont le brouillon attend une personne. Un brouillon n'est jamais dans le registre, ni dans ses exports, tant que personne ne l'a confirmé |

Pour un magasin de données que Sécurité des données a trouvé, aucune analyse ne peut savoir pourquoi il contient des données personnelles, combien de temps, sur quelle base ni sur qui : écrivez-le dans ses **Paramètres**, ou confirmez les brouillons de OneUptime AI. L'API de Sécurité des données fournit aussi le registre et les scores, à `/data-security/record-of-processing`, `/data-security/compliance` et, pour une seule ressource, `/data-security/resource-compliance`, à quiconque peut lire les magasins de données (voir [Intégrations de Sécurité des données](/docs/data-security/integrations#api-terraform-et-mcp)).

### Les brouillons de OneUptime AI

OneUptime AI rédige la **Finalité**, la **Conservation**, la **Base légale** et les **Personnes concernées** d'un magasin de données à partir de ce que Sécurité des données en sait : les types de données trouvés, son nom, ses balises et sa description, les services qui l'utilisent et ce que leurs équipes ont écrit de leur rôle, où vont ses données et où elles sont conservées. Il ne voit jamais une valeur de vos données (voir [OneUptime AI dans Sécurité des données](/docs/data-security/ai)).

- **Un brouillon porte la mention Brouillon** et dit pourquoi, avec les faits sur lesquels il repose à portée de clic. Il n'entre dans le registre que lorsque vous appuyez sur **Confirmer**, ou que vous le reformulez avec vos propres mots via **Modifier**.
- **Vos mots ne sont jamais remplacés par un brouillon.** Un champ que vous avez écrit n'est plus jamais rédigé. Un brouillon que vous avez confirmé n'est rédigé à nouveau que si un fait sur lequel il repose change, et il est alors proposé, pas appliqué : marqué **Modification proposée**, avec ce qui a changé, **Utiliser le nouveau brouillon** et **Conserver la valeur actuelle**.
- **Examiner les brouillons**, sur la carte **Registre des traitements**, parcourt un par un les magasins de données dont les brouillons vous attendent. Les **Paramètres** d'un magasin de données ont les mêmes champs, avec **Rédiger avec OneUptime AI** pour ceux qui sont vides.
- **De lui-même**, OneUptime AI rédige une fois par jour les champs vides des magasins de données les plus risqués, tant que **Travailler sur les nouveaux problèmes** est activé dans **Sécurité des données → IA**, comme vos règles IA le permettent.

La conservation de la télémétrie d'un service, les destinataires et les transferts sont déduits par du code simple, jamais rédigés. Les brouillons sont un point de départ, pas un conseil juridique : faites-les vérifier par la personne responsable de votre conformité.

### Magasins de données que OneUptime conserve pour votre sécurité

Quatre magasins de données contiennent des adresses IP et des noms d'utilisateur à dessein, pour protéger votre réseau : **Événements de sécurité**, **Flux réseau**, **Coffre d'adresses de sécurité** et **Coffre d'utilisateurs de sécurité**. Le registre liste chacun de ceux que votre projet possède. OneUptime les déclare au lieu de les trouver : ce qu'ils contiennent est connu par conception, donc aucune analyse ne les lit, aucun contrôle ne s'y applique, et le fait qu'ils contiennent ces adresses et ces noms n'est jamais un problème, puisque c'est leur raison d'être. Ils portent la mention **Déclaré par OneUptime** dans **Magasins de données**, et la **Vue d'ensemble** et les scores des référentiels les laissent de côté.

| Magasin de données | Ce qu'il contient | Conservation | Qui peut le lire |
| --- | --- | --- | --- |
| Événements de sécurité | Les adresses IP, noms d'utilisateur et adresses e-mail de qui a agi et de ce qui a été touché | La [conservation de la télémétrie](/docs/telemetry/data-retention) de votre projet, lue chaque fois que le registre l'est, si bien qu'un changement s'applique aussitôt | Propriétaires du projet, Administrateurs du projet, Administrateurs de la sécurité, Membres de la sécurité, Lecteurs de la sécurité et quiconque a Read Security Event |
| Flux réseau | Les adresses IP de qui a communiqué avec qui | 30 jours après l'arrivée d'un flux | Quiconque peut lire les appareils réseau |
| Coffre d'adresses de sécurité | L'adresse IP derrière chaque jeton qu'une règle d'adresse IP qui hache a laissé dans les journaux et les traces que lit [Événements de sécurité](/docs/telemetry/security-events) | 30 jours après la dernière apparition d'une adresse | Seules les analyses d'Événements de sécurité, au sein de OneUptime : aucune personne, page, exportation, API ni aucun outil d'IA |
| Coffre d'utilisateurs de sécurité | L'utilisateur derrière chaque jeton qu'une règle qui hache a laissé là où [Événements de sécurité](/docs/telemetry/security-events) lit un utilisateur dans les journaux et les traces | 30 jours après la dernière apparition d'un utilisateur | Seules les analyses d'Événements de sécurité, au sein de OneUptime : aucune personne, page, exportation, API ni aucun outil d'IA |

La finalité de chacun est « Sécurité des réseaux et de l'information (considérant 49 du RGPD) ». Pour écrire votre propre finalité ou durée de conservation, utilisez **Modifier le registre** dans les **Paramètres** du magasin de données : un champ laissé vide garde celle de OneUptime.

Un magasin de données est listé tant que votre projet conserve ses données : le coffre d'adresses, tant qu'une règle d'adresse IP activée hache les journaux ou les traces que lit Événements de sécurité, le coffre d'utilisateurs, tant qu'une règle activée de tout autre modèle le fait, et chacun pendant 31 jours ensuite (voir [Masquer les données sensibles](/docs/telemetry/drop-filters-and-scrub-rules#masquer-les-données-sensibles)). Une fois ses données disparues, le magasin de données est archivé, et il revient avec votre finalité et votre durée de conservation si les données reviennent.

Pour effacer une personne de « Coffre d'utilisateurs de sécurité », ainsi que des événements et des cas qui la nomment par son intermédiaire, déposez une demande d'effacement : voir [Effacer une personne](/docs/telemetry/security-events#effacer-une-personne).

## Analyses d'impact

L'article 35 du RGPD exige une analyse d'impact relative à la protection des données avant un traitement susceptible d'engendrer un risque élevé. Sécurité des données indique quels magasins de données en ont besoin : un magasin de données qui contient des catégories particulières de données, comme des données de santé, des données sur de nombreuses personnes (environ 100 000 enregistrements ou plus), ou des données qui quittent les pays des personnes concernées.

La page **Analyse d'impact** d'un magasin de données, dans son menu sous **Paramètres**, indique pourquoi le magasin en a besoin, ou qu'il n'en a pas besoin. **Rédiger l'analyse d'impact** demande à OneUptime AI les quatre parties qu'exige l'article 35(7), à partir du registre du magasin, de ses problèmes ouverts et de ceux corrigés récemment, de son degré d'exposition, du nombre de ceux qui peuvent y accéder et de son chiffrement :

| Partie | Article |
| --- | --- |
| Le traitement et ses finalités | Art. 35(7)(a) |
| Nécessité et proportionnalité | Art. 35(7)(b) |
| Risques pour les personnes concernées | Art. 35(7)(c) |
| Mesures pour faire face aux risques | Art. 35(7)(d) |

Chaque partie indique qui l'a écrite et quand, avec les faits sur lesquels repose une partie rédigée. **Modifier** fait d'une partie la vôtre, et elle n'est plus jamais rédigée ; **Rédiger à nouveau** ne rédige que les parties que personne n'a modifiées. Une partie écrite sur des faits qui ont changé depuis le signale. **Exporter en PDF** et **Exporter en Markdown** téléchargent l'analyse d'impact.

## Preuves d'audit

**Preuves d'audit**, sur le référentiel que vous choisissez dans **Sécurité des données → Conformité**, montre ce qu'un auditeur lit sous chacune de ses exigences, sur les 30, 90, 180 ou 365 derniers jours :

- les magasins de données de son périmètre, et l'état de ses contrôles ;
- les problèmes de ses contrôles ouverts et corrigés sur la période, et la rapidité de leur correction ;
- les risques acceptés à son titre, avec leurs motifs et leur expiration ;
- les ressources qui l'ont désactivé, et pourquoi.

**Rédiger les preuves** demande à OneUptime AI un paragraphe sous chaque exigence, fidèle à ces faits ; **Modifier** fait d'un paragraphe le vôtre, et il n'est plus jamais rédigé. Une exigence sans paragraphe montre ses preuves telles quelles. **Exporter en PDF** et **Exporter en Markdown** téléchargent les preuves avec deux annexes : le registre des traitements des magasins de données du périmètre, et l'historique des problèmes qu'elles citent.

## Prochaines étapes

:::cards
- [Contrôles et problèmes de Sécurité des données](/docs/data-security/checks-and-issues): Les contrôles derrière chaque exigence, et comment les corriger.
- [Flux de données, accès et résidence](/docs/data-security/flows-access-residency): Les règles de résidence, pour les transferts au titre du RGPD, de la LGPD et de la DPDP.
- [Types de données sensibles](/docs/data-security/data-types): Les types de données qui font entrer un magasin de données dans le périmètre d'un référentiel.
:::
