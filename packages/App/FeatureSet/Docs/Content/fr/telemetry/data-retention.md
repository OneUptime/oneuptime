# Rétention des données

OneUptime conserve vos journaux, vos traces, vos métriques et vos profils pendant un certain nombre de jours, puis les supprime : 15 jours, sauf si vous changez ce nombre. Cette page explique comment ce nombre est déterminé, comment le changer pour tout le projet, et comment conserver une partie de la télémétrie plus ou moins longtemps que le reste.

:::cards
- [Combien de temps la télémétrie est conservée](#combien-de-temps-la-télémétrie-est-conservée): L'ordre dans lequel OneUptime lit les paramètres.
- [Changer la rétention du projet](#changer-la-rétention-du-projet): Un seul nombre pour toute votre télémétrie.
- [Conserver une partie de la télémétrie plus ou moins longtemps](#conserver-une-partie-de-la-télémétrie-plus-ou-moins-longtemps): Par type, gravité, statut ou service.
- [Ce que coûte la rétention](#ce-que-coûte-la-rétention): La facturation sur OneUptime Cloud, le disque en auto-hébergement.
:::

## Combien de temps la télémétrie est conservée

Chaque journal, span, point de métrique et échantillon de profil reçoit sa rétention à son arrivée. OneUptime calcule combien de jours le conserver, appose la date à laquelle il expire, et le supprime après cette date. Le paramètre le plus précis l'emporte :

```mermaid title="Quel paramètre décide combien de temps un enregistrement est conservé"
flowchart TB
    arrive["Un journal, un span ou<br/>un point de métrique<br/>arrive"] --> resource{"Défini sur son<br/>service ou sa<br/>ressource ?"}
    resource -->|"Non"| byType{"Défini sur le<br/>projet pour<br/>ce type ?"}
    byType -->|"Non"| projectDefault["Défaut du projet :<br/>15 jours, sauf<br/>changement"]
    resource -->|"Oui"| stamped["Daté d'une expiration :<br/>arrivée plus<br/>les jours"]
    byType -->|"Oui"| stamped
    projectDefault --> stamped
    stamped --> deleted["Supprimé après<br/>cette date"]
```

En détail, OneUptime lit ces paramètres dans cet ordre, et le premier qui est défini décide :

| Ordre | Paramètre | Où il se définit |
| --- | --- | --- |
| 1 | Des jours pour une gravité de journal ou un statut de span, pour un service ou une ressource | **Rétention par type de télémétrie**, sous **Plus de paramètres** sur sa page **Paramètres** |
| 2 | Des jours pour un type de télémétrie, pour un service ou une ressource | La même carte |
| 3 | Des jours pour tout ce qui vient d'un service ou d'une ressource | **Conservation des données de télémétrie**, sous **Plus de paramètres** sur la même page |
| 4 | Des jours pour une gravité de journal ou un statut de span, pour le projet | **Rétention par type de télémétrie**, sous **Plus de paramètres** sur **Rétention des données** |
| 5 | Des jours pour un type de télémétrie, pour le projet | La même carte |
| 6 | Des jours pour tout le reste | **Conservation par défaut (jours)**, sur **Rétention des données** |

- **Les paramètres 1 à 5 sont des remplacements de rétention.** Ils font partie de l'[Édition Enterprise](/docs/self-hosted/enterprise), et du plan Scale sur OneUptime Cloud. Sans eux, chaque enregistrement est conservé selon le défaut du projet.
- **Un changement s'applique à la nouvelle télémétrie.** Un enregistrement garde la date qui lui a été apposée : une rétention plus courte ne le supprime pas plus tôt, et une plus longue ne le conserve pas plus longtemps. Les nouveaux enregistrements suivent un changement en cinq minutes environ.
- **Les exceptions suivent ce dans quoi elles ont été trouvées.** Une exception est conservée aussi longtemps que le span ou le journal d'où elle vient. Les Session Replays ont leur propre rétention : voir [Autres données avec leur propre rétention](#autres-données-avec-leur-propre-rétention).
- **Les événements de sécurité sont conservés de la même façon.** Les règles de détection, Exécuter sur les événements passés et les chasses ne remontent qu'aussi loin que les événements de sécurité sont conservés, et le disent là où il leur en faudrait plus : voir [Événements de sécurité](/docs/telemetry/security-events).
- **Rétention maximale pour tout le serveur.** Sur une installation auto-hébergée, l'administrateur d'instance peut définir **Rétention maximale de télémétrie (jours)** et **Rétention par défaut de télémétrie (jours)** dans l'Admin Dashboard (avec des exceptions facultatives par projet). Les nouveaux enregistrements ne dépassent jamais le maximum effectif, tandis que les réglages enregistrés restent intacts.
- **Dix ans au maximum.** Aucun paramètre ne conserve la télémétrie plus de 3 650 jours : OneUptime refuse un nombre plus grand, et compte pour 3 650 celui qui a été enregistré auparavant.

## Avant de commencer

- **Un rôle qui modifie le projet.** Propriétaire du projet ou Administrateur du projet changent la rétention du projet. La rétention d'un service ou d'une ressource demande le rôle qui modifie ses autres paramètres.
- **Pour les remplacements, l'Édition Enterprise ou le plan Scale.** Une installation auto-hébergée a besoin d'une licence Enterprise, et un projet OneUptime Cloud du plan Scale ou supérieur. La rétention par défaut du projet existe dans toutes les éditions et tous les plans.

## Changer la rétention du projet

:::steps
### Ouvrir la rétention des données

Allez dans **Paramètres du projet → Télémétrie & APM → Rétention des données**. **Télémétrie & APM** est replié au départ dans le menu latéral : cliquez dessus pour l'ouvrir. La carte **Conservation des données de télémétrie** affiche la **Conservation par défaut (jours)**.

### Fixer le nombre de jours

Cliquez sur **Modifier les paramètres de rétention**, saisissez le nombre de jours, au moins 1, et cliquez sur **Enregistrer les modifications**.
:::

Le nouveau nombre s'applique à chaque enregistrement qui arrive ensuite et qui n'a pas de remplacement à lui.

## Conserver une partie de la télémétrie plus ou moins longtemps

Les remplacements gardent plus longtemps ce dont vous avez besoin et moins longtemps le reste : les journaux d'erreur pendant un trimestre, par exemple, et les journaux de débogage quelques jours.

### Pour tout le projet

Sous le défaut, repliée sous **Plus de paramètres**, la carte **Rétention par type de télémétrie** fixe des jours pour chaque type de télémétrie. Cliquez sur **Modifier les remplacements**, remplissez les champs dont vous avez besoin, et laissez les autres vides :

| Type | Champs |
| --- | --- |
| Journaux | **Valeur par défaut des journaux (jours)**, et un champ pour chaque gravité de journal |
| Traces | **Valeur par défaut des traces (jours)**, et un champ pour chaque statut de span : Erreur, Ok et Non défini |
| Métriques | **Valeur par défaut des métriques (jours)** |
| Profils | **Valeur par défaut des profils (jours)** |

Un champ laissé vide se rabat sur le paramètre suivant de l'ordre ci-dessus, donc une gravité sans jours à elle conserve ses journaux selon le défaut des journaux.

### Pour un service ou une ressource

Ouvrez la page **Paramètres** du service ou de la ressource, puis **Plus de paramètres**. Sa carte **Conservation des données de télémétrie** contient **Conserver les données de télémétrie pendant (jours)**, un seul nombre pour tout ce qu'il envoie, et sa carte **Rétention par type de télémétrie** a les mêmes champs que celle du projet. Laissez un champ vide pour utiliser les paramètres du projet.

Les services, les hôtes, les clusters Kubernetes, les hôtes Docker et Podman, les clusters Docker Swarm, Proxmox et Ceph, les baies de stockage, les vCenter, les bases de données, les fonctions serverless, les environnements cloud, les applications RUM et les flottes IoT ont tous ces cartes. Voir [Services](/docs/telemetry/services#modifier-un-service) pour la page **Paramètres** d'un service.

### Quand le plan ou la licence n'inclut plus les remplacements

- **Sur une installation auto-hébergée**, les remplacements cessent de s'appliquer une fois l'essai Enterprise ou la période de grâce terminés sans licence. La nouvelle télémétrie est conservée selon le défaut du projet, les cartes passent en lecture seule, et rien de ce que vous avez défini n'est supprimé : activez une licence et ils s'appliquent de nouveau. Voir [Édition Enterprise](/docs/self-hosted/enterprise#quand-une-licence-expire-ou-manque).
- **Sur OneUptime Cloud**, un remplacement qu'un essai ou un plan supérieur a laissé défini continue de s'appliquer sous le plan Scale, et la télémétrie est facturée pour les jours qu'il fixe. Vous pouvez le supprimer dans tous les plans : cliquez sur **Supprimer le remplacement** sous la carte de mise à niveau. Celui du projet se trouve sous **Plus de paramètres** sur **Rétention des données**, et celui d'un service ou d'une ressource sous **Plus de paramètres** sur sa page **Paramètres**. Via l'API, mettez `telemetryRetentionConfig` à `null` et, pour un service ou une ressource, `retainTelemetryDataForDays` aussi. Définir à nouveau un remplacement, même avec moins de jours, demande le plan Scale.

## Autres données avec leur propre rétention

| Données | Conservées pendant | Où la changer |
| --- | --- | --- |
| Session Replays | 7 jours, sauf changement | La politique de replay de l'application RUM : voir [Gérer les applications](/docs/rum/applications#rétention-de-la-relecture-de-session). |
| Journaux des moniteurs, une ligne par vérification | 1 jour, sauf changement | Sur une installation auto-hébergée, **Rétention des journaux du moniteur (jours)** dans l'Admin Dashboard |
| Métriques des moniteurs, et les métriques que les SLO enregistrent | 30 jours, sauf changement | Sur une installation auto-hébergée, **Rétention des métriques du moniteur (jours)** dans l'Admin Dashboard |
| [Utilisation de la télémétrie](/docs/telemetry/usage), un compte par ressource, signal et jour | 120 jours, sauf changement | Sur une installation auto-hébergée, **Rétention de l'utilisation de la télémétrie (jours)** dans l'Admin Dashboard |
| Incidents et alertes résolus, avec leurs chronologies, leurs notes et leurs fichiers | Jusqu'à ce que le projet choisisse une durée | **Incidents → Paramètres → Rétention des données** et **Alertes → Paramètres → Rétention des données** : voir [Rétention des données](/docs/incidents/settings#rétention-des-données). Sur une installation auto-hébergée, **Conserver au maximum** dans l'Admin Dashboard soumet tous les projets à une limite |
| Journaux de notification : e-mails, SMS, appels, notifications push, webhooks et messages WhatsApp, Telegram et d'espace de travail | 30 jours, sauf changement ; 3 jours sur OneUptime Cloud | Sur une installation auto-hébergée, **Journaux de notification** dans l'Admin Dashboard |
| Journaux d'exécution : exécutions de flux de travail, exécutions de politiques d'astreinte et les alertes qu'elles ont envoyées, exécutions de pipelines de données et journaux IA | 90 jours, sauf changement ; sur OneUptime Cloud, 30 jours, et 90 pour les exécutions de pipelines de données | Sur une installation auto-hébergée, **Journaux d'exécution** dans l'Admin Dashboard |
| La vérification derrière chaque incident, alerte et changement de statut d'un moniteur, telle que **Voir les journaux** l'affiche | En entier pendant 90 jours, sauf changement, 90 jours sur OneUptime Cloud ; ensuite, seulement son résumé : code de statut, temps de réponse et critères remplis | Sur une installation auto-hébergée, **Vérifications complètes** dans l'Admin Dashboard |
| Les tâches de code, les investigations d'incidents et d'alertes et les conversations de OneUptime AI, avec chaque étape effectuée par l'IA | 90 jours, sauf changement, 90 jours sur OneUptime Cloud, à compter du dernier message d'une tâche ou d'une conversation ; ce qui est encore en cours est conservé, tout comme une tâche dont la demande de tirage est ouverte ou dont le correctif fusionné est encore vérifié en production | Sur une installation auto-hébergée, **Tâches, investigations et conversations** dans l'Admin Dashboard |
| Les changements de statut de chaque moniteur, avec la vérification derrière chacun, et son fil d'activité | Tous, sauf changement ; sur OneUptime Cloud, les éléments du fil d'activité pendant 3 ans | Sur une installation auto-hébergée, **Changements d'état** dans l'Admin Dashboard |

### Historique de statut des moniteurs

Le temps de fonctionnement, les pages de statut et les SLO sont calculés à partir des changements de statut de chaque moniteur, donc tous sont conservés jusqu'à ce qu'un administrateur choisisse une durée sous **Historique de statut des moniteurs** dans l'Admin Dashboard : 400 jours, ou 2, 3 ou 5 ans. Ensuite, chaque jour :

- Chaque changement de statut terminé depuis plus longtemps est supprimé, avec la vérification qui l'a déclenché, ainsi que chaque élément plus ancien du fil d'activité d'un moniteur.
- Le statut actuel d'un moniteur, et chaque changement qui couvre une partie des 90 derniers jours, restent toujours, afin que les pages de statut, les vues d'ensemble des moniteurs et les groupes de moniteurs ne perdent jamais un jour qu'ils affichent.
- Chaque durée est plus longue que les 366 jours sur lesquels un SLO peut remonter, donc un SLO mesure la même chose.
- Le temps de fonctionnement sur une plage qui commence avant le plus ancien changement conservé ne compte que le temps que couvrent les changements conservés, et la chronologie de statut d'un moniteur commence à ce changement.

## Ce que coûte la rétention

- **Sur OneUptime Cloud**, la télémétrie est facturée par Go ingéré, et le prix par Go inclut 15 jours de rétention. Une rétention plus longue coûte proportionnellement plus : 30 jours coûtent deux fois plus par Go que 15. Une rétention plus courte coûte proportionnellement moins, mais une rétention de moins de 7 jours est facturée comme 7 jours. Chaque enregistrement est facturé pour les jours où il est conservé : un type de télémétrie, une gravité de journal, un statut de span ou un service que vous conservez plus longtemps coûte plus que le reste, et ce que vous conservez moins longtemps coûte moins. Une exception ne coûte pas plus quand elle est conservée plus longtemps avec le journal ou le span d'où elle vient. Un remplacement qu'un essai ou un plan supérieur a laissé défini compte aussi, jusqu'à ce que [vous le supprimiez](#quand-le-plan-ou-la-licence-ninclut-plus-les-remplacements). **Paramètres du projet → Télémétrie & APM → Utilisation** montre, jour par jour, combien chaque service a envoyé et combien de temps c'est conservé.
- **En auto-hébergement**, la télémétrie vit dans ClickHouse, et la rétention multiplie son disque. Voir [Dimensionnement](/docs/installation/sizing#la-rétention-et-son-effet-sur-le-stockage).

La télémétrie dont vous n'avez pas besoin ne coûte rien si elle n'est jamais stockée : les [Filtres de suppression et règles de masquage](/docs/telemetry/drop-filters-and-scrub-rules) la jettent à son arrivée.

## Dépannage

:::details J'ai réduit la rétention, mais les anciennes données sont toujours là
Un enregistrement garde la date d'expiration qui lui a été apposée à son arrivée. Les enregistrements stockés avant le changement sont supprimés à leurs propres dates, et seuls les nouveaux suivent la nouvelle rétention.
:::

:::details Les cartes de remplacement affichent une invitation à la mise à niveau
Les remplacements de rétention demandent l'Édition Enterprise sur une installation auto-hébergée, et le plan Scale sur OneUptime Cloud. D'ici là, tout est conservé selon le défaut du projet.
:::

:::details L'espace disque revient un jour après l'expiration des données
Les enregistrements expirés n'apparaissent plus dans les recherches, les graphiques et les listes dès qu'ils expirent. Sur le disque, les journaux, les métriques, les traces, les exceptions et les profils sont supprimés au premier minuit qui suit, donc leur espace revient jusqu'à un jour plus tard.
:::

## Étapes suivantes

:::cards
- [Clés d'ingestion](/docs/telemetry/ingestion-keys): Envoyer de la télémétrie dans votre projet.
- [Filtres de suppression et règles de masquage](/docs/telemetry/drop-filters-and-scrub-rules): Ne garder que la télémétrie dont vous avez besoin.
- [Services](/docs/telemetry/services): Fixer la rétention propre d'un service.
- [Édition Enterprise](/docs/self-hosted/enterprise): Ce qu'apportent les remplacements de rétention.
:::
