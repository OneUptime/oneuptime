# Vue d'ensemble de l'inventaire

L'inventaire est une liste unique de tout ce que OneUptime sait de votre parc : services, hôtes, objets Kubernetes, machines virtuelles, équipements réseau, ressources cloud, appareils IoT, fonctions serverless, et même ce qui n'envoie aucune télémétrie. L'essentiel se remplit tout seul à partir de ce que OneUptime surveille déjà. Vous ajoutez ce que la surveillance ne peut pas lui dire : à quoi sert une chose, à qui elle appartient, quand sa garantie expire. Le [Glossaire](/docs/introduction/glossary#ce-que-vous-surveillez) explique ce qu'est chaque type d'enregistrement qu'il contient.

:::cards
- [Comment les éléments arrivent dans l'inventaire](#comment-les-éléments-arrivent-dans-linventaire): Découverts, répliqués ou ajoutés par vous.
- [S'y retrouver](#sy-retrouver): Les pages de l'inventaire et les pages propres à chaque élément.
- [Voir tous les agents dans une seule liste](#voir-tous-les-agents-dans-une-seule-liste): Ce qui n'envoie plus rien, ce qui n'est plus à jour, et comment en être averti.
- [Importer des appareils depuis Esper](#importer-des-appareils-depuis-esper): Chaque appareil Android et Apple qu'enrôle votre tenant Esper, tenu à jour.
- [Importer des appareils depuis Microsoft Intune](#importer-des-appareils-depuis-microsoft-intune): Chaque PC Windows, Mac, iPhone, iPad et appareil Android géré par Intune, tenu à jour.
- [Importer des appareils depuis Workspace ONE UEM](#importer-des-appareils-depuis-workspace-one-uem): Chaque téléphone, tablette et ordinateur géré par Workspace ONE, tenu à jour.
- [Importer des appareils depuis SOTI MobiControl](#importer-des-appareils-depuis-soti-mobicontrol): Chaque appareil durci, téléphone, tablette et ordinateur géré par MobiControl, tenu à jour.
- [Ajouter quelque chose à la main](#ajouter-quelque-chose-à-la-main): Une API tierce, une base de données externe ou une appliance.
- [Archiver plutôt que supprimer](#archiver-plutôt-que-supprimer): La façon de ranger la liste qui tient dans le temps.
:::

## Comment les éléments arrivent dans l'inventaire

OneUptime surveille déjà votre parc, donc le catalogue se construit à partir de ce qu'il observe plutôt que de ce que quelqu'un a pensé à saisir. Chaque élément a une source, et la source décide à qui appartient l'élément : si vous pouvez le modifier, et s'il peut disparaître de lui-même.

```mermaid title="Trois chemins vers une seule liste"
flowchart TB
    T["Votre<br/>télémétrie"] -->|"Découvert"| I["Inventaire : un élément<br/>par chose, avec une<br/>clé d'identité stable"]
    R["Les sondes<br/>de OneUptime"] -->|"Répliqué toutes<br/>les 15 minutes"| I
    Y["Ce qui<br/>n'envoie pas<br/>de télémétrie"] -->|"Ajouté<br/>par vous"| I
    I --> L["Tous les éléments,<br/>Topologie<br/>et les pages d'élément"]
    I --> X["Champs personnalisés,<br/>export CSV et API"]
```

| Source | Dans l'API | D'où elle vient | Combien de temps elle reste |
| --- | --- | --- | --- |
| **Découvert** | `discovered` | Les attributs de ressource OpenTelemetry, lus à l'arrivée de la télémétrie : un service, un hôte, un objet Kubernetes ou une machine virtuelle qui envoie de la télémétrie. | Réenregistré à chaque lot. Retiré une fois resté silencieux plus longtemps que la fenêtre de son type, ou archivé si vous y avez écrit quelque chose (voir plus bas). |
| **Répliqué** | `inventory` | Un enregistrement qu'une sonde de OneUptime tient à jour : équipements réseau, ressources cloud, appareils IoT, fonctions serverless, applications RUM, hôtes Docker, hôtes Podman et les appareils qu'importe une connexion à un gestionnaire d'appareils. Copié toutes les 15 minutes, et un appareil géré chaque fois que sa connexion est lue. | Aussi longtemps que son enregistrement. Supprimez l'enregistrement, et l'élément part avec lui, ou est archivé si vous y avez écrit quelque chose. |
| **Ajouté par vous** | `manual` | Ajouté par vous, pour quelque chose que OneUptime ne peut pas voir : une API tierce, une base de données gérée par un fournisseur, une appliance dans une baie. | Jusqu'à ce que vous le supprimiez. Rien ne le fait expirer. |

Un élément découvert ou répliqué ne peut pas être renommé ni changer de type : sa source écraserait la modification à son prochain passage. La page **Paramètres** de l'élément indique où faire plutôt une modification durable. Ce que vous pouvez toujours ajouter à n'importe quel élément, quelle que soit sa source, ce sont des valeurs de champs personnalisés : voir [Champs personnalisés de l'inventaire](/docs/inventory/custom-fields).

### Combien de temps reste un élément silencieux

Un élément découvert a un battement de cœur. Chaque fois que de la télémétrie arrive pour lui, son heure de dernière observation avance, et la colonne **Statut** de la liste indique à quel point elle est récente. Il en va de même d'un appareil géré : chaque fois qu'il contacte son gestionnaire d'appareils. Les autres éléments répliqués et ceux que vous avez ajoutés n'ont pas de battement de cœur, donc leur statut reste vide plutôt que d'alarmer.

| Statut | Ce que cela signifie |
| --- | --- |
| **En direct** | Vu au cours des 30 dernières minutes. |
| **Récent** | Vu au cours de la dernière journée. |
| **Obsolète** | Pas vu depuis plus d'une journée. La page **Devenu silencieux** les liste. |

Toutes les trois heures, OneUptime retire les éléments découverts restés silencieux plus longtemps que la fenêtre de leur type, archivés compris. Un élément qui contient quelque chose que vous avez écrit (une valeur de champ personnalisé, une description ou une relation ajoutée par l'API) est archivé au lieu d'être retiré, et revient dans la liste dès que sa télémétrie arrive à nouveau. Les éléments répliqués et ceux que vous avez ajoutés ne sont jamais retirés de cette façon.

| Type d'élément | Retiré après ce délai sans télémétrie |
| --- | --- |
| Pods, déploiements, invités Proxmox, instances OpenStack et machines virtuelles VMware | 1 jour |
| Nœuds et espaces de noms Kubernetes, nœuds Proxmox, hyperviseurs OpenStack, hôtes, clusters et datastores VMware, ainsi que les bases de données et services distants que vos traces appellent | 7 jours |
| Services, hôtes, clusters Kubernetes, Proxmox et Ceph, clouds OpenStack, baies de stockage, vCenters, pools XCP-ng et clusters Docker Swarm | 30 jours |

Une relation que OneUptime a découverte est retirée dès qu'elle n'a pas été revue pendant 30 jours.

## S'y retrouver

Ouvrez **Produits → Ressources → Inventaire**. Son menu latéral contient ces pages. **Par source**, **Paramètres**, **Aide** et **Avancé** sont repliés au départ : cliquez sur le titre d'une section pour l'ouvrir.

| Page | Ce que vous y trouvez |
| --- | --- |
| **Vue d'ensemble** | Combien d'éléments vous avez, ce qu'ils sont, combien sont devenus silencieux, et ce qui a été ajouté le plus récemment. |
| **Tous les éléments** | Chaque élément. Cherchez par nom, description ou clé d'identité, filtrez la liste par type, source, statut, emplacement ou champ personnalisé, et ajoutez un élément à la main. |
| **Flotte** | Chaque agent, collecteur, sonde personnalisée, Runner et connexion que vous avez mis en place, avec son état et sa version : [Voir tous les agents dans une seule liste](#voir-tous-les-agents-dans-une-seule-liste). |
| **Appareils gérés** | Vos connexions à des gestionnaires d'appareils (Esper, Microsoft Intune, Workspace ONE UEM et SOTI MobiControl), et chaque appareil qu'elles importent, avec son statut, son groupe, son modèle et son système d'exploitation. |
| **Topologie** | Comment les éléments sont reliés : les services, ce qu'ils appellent, et les hôtes, pods et équipements sur lesquels ils tournent. |
| **Devenu silencieux** | Les éléments dont on n'a pas eu de nouvelles depuis plus d'une journée : les éléments découverts qui n'ont pas envoyé de télémétrie, et les appareils qui ont cessé de contacter leur gestionnaire d'appareils. |
| **Par source** | Les éléments d'une source : **Découvert**, **Répliqué** ou **Ajouté par vous**. |
| **Paramètres → Champs personnalisés** | Les champs que votre projet tient sur chaque élément. |
| **Aide → Documentation** | Un court guide de l'inventaire, avec les types d'éléments qu'il reconnaît. |
| **Avancé → Archivé** | Les éléments que vous avez archivés. Désarchivez-les d'ici. |

Ouvrez un élément : son propre menu latéral contient sa **Vue d'ensemble** (son type, sa source et son statut, et chaque attribut observé sur lui), ses **Connexions** et ses **Champs personnalisés** ; ses **Journaux**, **Traces**, **Métriques**, **Profils** et **Exceptions** ; et ses **Incidents**, **Alertes** et **Maintenance planifiée**. Sous **Avancé** se trouvent ses **Paramètres**, ses **Journaux d'audit** et **Supprimer l'élément**. Les pages de télémétrie montrent ce que l'élément lui-même a envoyé. Les incidents, alertes et événements de maintenance sont ceux de la ressource liée que l'élément représente — un service, un hôte, un cluster Kubernetes, Proxmox, Ceph ou Docker Swarm, un hôte Docker ou Podman, un vCenter, un pool XCP-ng, un cloud OpenStack, une baie de stockage, une base de données ou une ressource cloud ; sur tout autre élément, ces pages indiquent quelle ressource consulter à la place.

### Où se trouve un élément

Sous son nom, **Tous les éléments** indique où se trouve chaque élément : l'hôte ESXi et le cluster d'une VM VMware, le cluster et le datacenter d'un hôte ESXi, le namespace et le cluster d'un pod. Les filtres **Cluster**, **Hôte** et **Datacenter** restreignent la liste aux éléments situés dans un ou plusieurs d'entre eux : toutes les VM sur `esx-node-07`, tous les hôtes de `cluster-alpha`. Chaque filtre liste les emplacements où se trouvent vos éléments, avec le nombre d'éléments dans chacun ; tapez un nom pour en trouver un parmi des milliers.

| Filtre | Correspond à |
| --- | --- |
| **Cluster** | Les VM VMware et les hôtes ESXi selon leur cluster vSphere, les nœuds et invités Proxmox selon leur cluster Proxmox, et les namespaces, nœuds, pods et déploiements Kubernetes selon leur cluster Kubernetes |
| **Hôte** | Les VM VMware selon leur hôte ESXi, et les instances OpenStack selon leur hyperviseur |
| **Datacenter** | Les VM VMware, les hôtes ESXi, les clusters et les datastores selon leur datacenter vSphere |

OneUptime évalue les filtres sur tous les éléments, pas seulement sur la page que vous consultez, si bien que le total et chaque page concordent quel que soit le nombre de vos éléments. Avec **n'est pas**, on garde les éléments qui ne se trouvent dans aucun emplacement de ce type, et les filtres se combinent entre eux et avec **Type** : les VM d'un cluster dans un datacenter.

### Détails de l'actif

Un hôte ou un équipement réseau a une carte **Détails de l’actif** qui décrit les deux de la même façon : nom d'hôte, adresse IP, adresse MAC, numéro de série, fabricant, modèle, version du firmware, système d'exploitation, version du système d'exploitation, type d'appareil et emplacement. La carte d'un appareil Android indique aussi son niveau de correctif de sécurité, fourni par l'Agent Android ou par son gestionnaire d'appareils. Elle indique aussi si le correctif est **Pas à jour**, comme la colonne **Niveau du correctif de sécurité**, et depuis combien de jours il date. Un fait que rien n'a signalé indique **Inconnu**, et la carte explique pourquoi c'est le cas et comment les inconnus se remplissent : un équipement qui ne les signale pas par SNMP, un équipement pas encore lu, ou un équipement Meraki dont le tableau de bord les détient.

- Les faits d'un hôte viennent des attributs de ressource de sa télémétrie : ses adresses IP et MAC, son architecture et son système d'exploitation d'emblée, et son numéro de série, sa marque, son modèle et son firmware une fois que vous les y apposez.
- Les faits d'un équipement réseau viennent de son interrogation SNMP, de son rôle et de son site. Ce que son interrogation n'a pas lu vient de la découverte : la dernière analyse de son adresse, la table ARP d'un routeur ou la résolution DNS de sa sonde. Un équipement sans ENTITY-MIB, comme un Meraki MX, obtient tout de même sa marque, son modèle et son système d'exploitation à partir de sa description système, et son adresse MAC à partir de ses propres ports. Son adresse IP n'est jamais affichée comme son nom d'hôte.
- Un équipement Meraki prend aussi dans le tableau de bord Meraki ce que son interrogation laisse vide, dont son numéro de série, son modèle et son firmware, quand une [connexion Meraki](/docs/monitor/network-traffic#cisco-meraki-sans-netflow) lit son organisation.

**Tous les éléments** permet de trouver les appareils Android sur lesquels agir. Son filtre **Niveau du correctif de sécurité** liste les appareils **Pas à jour**, dont le niveau de correctif de sécurité date de plus de 90 jours, selon la règle qu'applique l'alerte Security Patch Out of Date du [moniteur d'hôte](/docs/monitor/host-monitor). Son filtre **Autorisations de l'agent** liste les appareils sur lesquels il manque encore à l'[Agent Android](/docs/telemetry/android-agent) READ_LOGS, READ_DROPBOX_DATA ou l'accès aux données d'utilisation. Chacun a une colonne du même nom, masquée jusqu'à ce que vous l'activiez, et l'export CSV la reprend. À côté, la colonne **ID dans le gestionnaire d'appareils** contient l'ID sous lequel le gestionnaire d'appareils connaît un appareil, comme l'ID Esper qu'attend `espercli secureadb connect --device`.

La carte indique d'où vient chaque fait et quand. La source que partagent la plupart des faits, comme le collecteur d'un hôte, la propre interrogation SNMP d'un équipement réseau ou l'analyse de découverte qui l'a lu, est nommée une seule fois, sous les faits. Toute autre source, comme la table ARP d'un routeur ou une valeur enregistrée sur l'équipement, est nommée sous son fait. Une valeur enregistrée sur un équipement réseau n'est jamais remplacée par ce que lit la découverte, et quand les deux diffèrent, la carte montre les deux.

La carte d'un équipement réseau a un bouton **Actualiser** pour qui peut modifier les équipements réseau. Il relit l'équipement maintenant : sa sonde l'interroge dans la minute, et sa connexion Meraki relit l'organisation. La carte indique quand la nouvelle lecture est arrivée, ou que la sonde n'a pas pu joindre l'équipement, et l'élément est copié depuis l'équipement dès que la lecture arrive.

Les mêmes faits sont des colonnes de la liste **Tous les éléments**, masquées jusqu'à ce que vous les activiez, et ils entrent dans son export CSV. [Exporter vers une CMDB](/docs/inventory/cmdb-sync#détails-de-lactif) liste leurs clés.

### Connexions

La page **Connexions** d'un élément liste ses voisins dans les deux sens, regroupés en **Appels**, **Appelé par**, **S'exécute sur** et **Associés**. Chaque groupe affiche son total (un groupe de plus de 100 000 connexions affiche « 100 000+ »), et **Afficher plus** parcourt le reste, si bien qu'un cluster, un espace de noms ou un nœud très chargé montre chaque connexion plutôt que les premières seulement. La page n'est limitée à aucune plage de temps : elle inclut les relations ajoutées à la main par l'API et les voisins archivés. Un voisin qui n'est plus dans l'inventaire est affiché par sa clé.

## Voir tous les agents dans une seule liste

**Flotte** liste tout ce que vous avez installé ou connecté pour que des données arrivent à OneUptime : les agents et les collecteurs, ce qu'une sonde lit sans agent, les sondes personnalisées, les Runners, les agents IA, et les connexions cloud, sécurité et données. Ce qui demande votre attention vient en premier : ce qui n'envoie plus rien, et ce qui signale une erreur. Un serveur avec deux agents, comme le collecteur hôte et l'agent Docker, a une ligne pour chacun, car chacun peut s'arrêter de son côté.

- **En trouver un parmi des milliers.** Réduisez la liste par état et par type, ou cherchez par nom, type ou version. L'adresse de la page garde vos choix : vous pouvez la mettre en favori ou l'envoyer à quelqu'un.
- **Garder les versions à jour.** **Mise à jour disponible** liste ce qui tourne avec une version plus ancienne que la plus récente connue de OneUptime. **Mettre à niveau** montre les étapes, que vous exécutez là où tourne l'agent.
- **Comprendre pourquoi l'un d'eux se tait.** **Dépanner** montre quand il a été vu pour la dernière fois, sa dernière erreur et ce qu'il faut vérifier.

### Être averti quand un agent n'envoie plus rien

Un seul moniteur suffit pour tous les agents d'un même type. Pour vos hôtes :

1. Ouvrez n'importe quel hôte sous **Produits → Infrastructure → Hôtes**, et allez dans **Recommandations**.
2. Choisissez **Toute la flotte (Tous les hôtes)**, pour qu'un seul moniteur couvre chaque hôte, y compris ceux que vous ajouterez plus tard.
3. Sélectionnez **Host Stopped Reporting**, choisissez qui est alerté, et créez-le.

Chaque hôte qui n'envoie rien pendant 10 minutes ouvre alors son propre incident ou sa propre alerte, qui se résout quand ses données reviennent. Cela marche aussi pour les clusters Kubernetes, Proxmox, Ceph et Docker Swarm, les hôtes Docker et Podman, les vCenters, les clouds OpenStack, les baies de stockage, les pools XCP-ng (**Pool Disconnected**) et les bases de données (**Engine Metrics Stopped**).

Le reste est surveillé autrement :

| Ce qui s'est arrêté | Qui est prévenu |
| --- | --- |
| Une sonde personnalisée | Ses propriétaires, après environ 3 minutes, puis à son retour. Pour être alerté comme pour toute panne, ajoutez un [moniteur d'état des sondes](/docs/monitor/probe-status-monitor). |
| Un Runner | Ses propriétaires, après 5 minutes, puis à son retour. |
| L'agent d'infrastructure | Ceux que son [moniteur Serveur / VM](/docs/monitor/server-monitor) alerte, après 3 minutes. |
| Une connexion cloud, sécurité ou données | Personne. Elle est en tête de Flotte, et [Santé de la configuration](/docs/introduction/home#santé-de-la-configuration) la liste. |

Une sonde ou un Runner sans propriétaire prévient les Propriétaires du projet.

## Importer des appareils depuis Esper

Connectez un tenant Esper, et chaque appareil qu'il enrôle figure dans l'inventaire : ses appareils Android, y compris ceux dont l'application n'a jamais démarré, et ses iPhone, iPad et Apple TV. Chaque appareil est un hôte, avec ce que seul Esper sait de lui : son groupe, son système d'exploitation et son build, son numéro de série et son IMEI, sa batterie et son stockage, et, pour un appareil Android, son niveau de correctif de sécurité et ses applications installées. Esper n'envoie rien de lui-même, donc OneUptime le lit selon une planification : les appareils toutes les 15 minutes, et les applications de chaque appareil Android toutes les 6 heures.

:::steps
### Créer une clé API dans Esper

Dans la console Esper, créez une clé sous API Key Management. OneUptime ne fait que lire, donc la clé d'un utilisateur dont le rôle Esper permet de lire les appareils, les groupes et les applications suffit. Une clé cesse de fonctionner dès qu'elle est remplacée, ou dès que son utilisateur est supprimé.

### Connecter le tenant

Allez dans **Produits → Ressources → Inventaire**, puis **Appareils gérés**, cliquez sur **Connecter un gestionnaire d'appareils**, et choisissez **Esper**. Saisissez le **Tenant**, c'est-à-dire le nom qui précède `.esper.cloud` dans l'adresse de votre console Esper (`acme` pour `acme.esper.cloud`), et la **Clé API**. **Plus de champs** contient le nom de la connexion et la fréquence à laquelle elle est lue.

### Vérifier la première lecture

**Connecter** teste la clé avant d'enregistrer quoi que ce soit : il indique combien d'appareils une lecture importera, ou ce qui ne va pas et comment le corriger. La première lecture commence dans la minute, et la ligne de la connexion indique comment elle s'est déroulée.
:::

| Ce qu'Esper signale | Où cela apparaît |
| --- | --- |
| Modèle, fabricant, numéro de série, système d'exploitation et sa version, build, et adresses IP et MAC | La carte **Détails de l’actif** de l'appareil, et les colonnes de **Tous les éléments** |
| Statut, dernier contact, groupe, niveau de correctif de sécurité, IMEI, batterie, stockage et agent Esper | La carte **Esper** de l'appareil, et la liste **Appareils** de la page **Appareils gérés** |
| Les applications et leurs versions | La liste **Applications installées** de l'appareil |
| Son ID d'appareil Esper | La colonne **ID dans le gestionnaire d'appareils** de **Tous les éléments** |

### Un appareil, pas deux

Une application ou l'Agent Android qui envoie de la télémétrie depuis un appareil ne forme qu'un seul élément avec l'appareil qu'importe Esper lorsqu'il nomme l'appareil comme le fait Esper. Définissez ces attributs de ressource à partir de la configuration gérée qu'Esper remplit sur chaque appareil :

| Attribut de ressource | Valeur de la configuration gérée | Ce que c'est |
| --- | --- | --- |
| `host.name` | `${esper.deviceName}` | Le nom de l'appareil dans Esper, comme `ESP-ID-AAAAW`. Obligatoire. |
| `host.serial_number` | `${esper.serialNumber}` | Le numéro de série de l'appareil. Facultatif. |

OneUptime trouve l'élément d'un appareil par son nom dans Esper, puis par son numéro de série, et n'en crée un que si aucun ne correspond. L'Agent Android définit les deux à partir de ses paramètres `device_name` et `device_serial`, et [Configuration Android](/docs/rum/android-setup#importer-le-parc-depuis-esper) montre la configuration gérée d'une application.

### Quand un appareil devient silencieux, ou quitte Esper

Un appareil Android qui n'a pas contacté Esper depuis 30 minutes est **Hors ligne**, et indique à quand remonte son dernier contact ; un iPhone, un iPad ou une Apple TV, qui contacte Esper quand le service push d'Apple le réveille, souvent à des heures d'intervalle, est **Hors ligne** après une journée. Le **Statut** de son élément suit son dernier contact, ou sa télémétrie quand elle est plus récente, si bien qu'un appareil silencieux depuis une journée figure sur la page **Devenu silencieux**.

Un appareil retiré d'Esper est marqué **Retiré**, et son élément est archivé : il quitte la liste, et attend sous **Avancé → Archivé**. Un appareil qui revient dans Esper revient dans la liste. 30 jours après son départ, l'appareil est supprimé, et son élément aussi, sauf si la télémétrie le signale aussi ou si vous y avez écrit quelque chose. Un élément où vous avez écrit quelque chose reste sous **Avancé → Archivé** jusqu'à ce que vous le supprimiez. Si l'appareil revient plus tard dans Esper, cet élément est de nouveau le sien, de retour dans la liste avec tout ce que vous avez écrit.

### Recevoir une alerte quand un appareil ne se manifeste plus

Dans **Appareils gérés**, cliquez sur **Configurer des alertes** sur la ligne de la connexion, et créez **Esper Android Device Stopped Checking In** et **Esper Apple Device Stopped Checking In**. Le premier ouvre une alerte pour chaque appareil Android qui n'a pas contacté Esper depuis plus d'une heure, le second pour chaque appareil Apple après plus d'une journée, chacune au nom de l'appareil et résolue dès qu'il se manifeste à nouveau.

Chaque lecture de la connexion enregistre il y a combien de minutes chaque appareil a contacté Esper pour la dernière fois, sous la forme de la métrique `oneuptime.managed_device.check_in.age`, et le moniteur vérifie la dernière valeur de chaque appareil toutes les 5 minutes. Un appareil qui exécute aussi l'Agent Android est laissé à **Host Stopped Reporting**, si bien qu'il n'alerte jamais deux fois, et un appareil retiré d'Esper résout son alerte. Une lecture qui échoue n'enregistre rien des appareils, si bien qu'aucune de leurs alertes ne s'ouvre ni ne se résout avant qu'une lecture réussisse de nouveau. Pour une flotte éteinte la nuit, relevez le seuil du moniteur.

Créez aussi **Esper Security Patch Out of Date** : chaque appareil Android dont le niveau de correctif de sécurité, selon Esper, date de plus de 90 jours ouvre sa propre alerte, résolue une fois l'appareil mis à jour. Chaque lecture enregistre depuis combien de jours date le niveau de correctif de chaque appareil Android, sous la forme de la métrique `oneuptime.managed_device.security_patch.age`. Un appareil qui exécute l'Agent Android est laissé au **Security Patch Out of Date** de son hôte, si bien qu'il n'alerte jamais deux fois.

Créez aussi **Esper Low Battery** et **Esper Storage Nearly Full** : chaque appareil dont la batterie, à la dernière lecture d'Esper, est sous 20 % ouvre sa propre alerte, tout comme chaque appareil dont le stockage est plein à plus de 90 %, chacune résolue une fois l'appareil rechargé ou de nouveau doté d'espace libre. Chaque lecture enregistre les deux, sous la forme des métriques `oneuptime.managed_device.battery.level` et `oneuptime.managed_device.storage.used`. Un appareil qui exécute l'Agent Android est laissé aux **Low Battery** et **Storage Nearly Full** de son hôte, qui alertent aux mêmes seuils, si bien qu'il n'alerte jamais deux fois.

Les alertes d'un appareil figurent aussi sur son élément : sa carte **Esper** liste les incidents et les alertes ouverts à son sujet, chacun avec un lien vers sa page, et les pages **Alertes** et **Incidents** d'un appareil que l'Agent Android ne signale pas listent chacun de ceux que les moniteurs de sa connexion ont levés à son sujet.

### Recevoir une alerte quand la connexion n'est plus lue

Créez **Esper Connection Stopped Reading**, et la connexion ouvre sa propre alerte dès qu'aucune de ses lectures n'a réussi depuis aussi longtemps que sa ligne attend avant que son **Statut** indique **Obsolète** : trois de ses intervalles de lecture et dix minutes de plus, et jamais moins d'une demi-heure, soit 55 minutes à l'intervalle par défaut de 15. Sa première étape de débogage liste les dernières valeurs de la connexion, chacune avec l'erreur sur laquelle sa lecture a échoué, et la première lecture qui réussit la résout. Chaque lecture, et chaque lecture dont la connexion devient due, enregistre depuis combien de minutes une lecture a réussi, sous la forme de la métrique `oneuptime.managed_device.connection.read.age`. Le moniteur attend aussi longtemps que l'intervalle de lecture de la connexion l'indique quand vous le créez. Désactiver la connexion résout l'alerte qu'elle avait ouverte, car rien n'est en retard pour une connexion désactivée, et les alertes de ses appareils restent telles quelles jusqu'à ce qu'elle lise à nouveau. Supprimer la connexion résout ce que les moniteurs qui ne lisent qu'elle avaient ouvert, et désactive leur surveillance.

## Importer des appareils depuis Microsoft Intune

Connectez un tenant Microsoft Intune, et chaque appareil géré par Intune figure dans l'inventaire : ses PC Windows, Mac, iPhone, iPad, appareils Android et machines Linux. Chaque appareil est un hôte, avec ce qu'Intune sait de lui : sa catégorie, son système d'exploitation et sa version, son numéro de série et son IMEI, sa conformité, son propriétaire et son inscription, son stockage, et les applications qu'Intune y a détectées. Intune n'envoie rien de lui-même, donc OneUptime le lit selon une planification : les appareils toutes les 15 minutes, et les applications de chaque appareil toutes les 6 heures.

:::steps
### Inscrire une application dans Microsoft Entra

Dans le centre d'administration Microsoft Entra, ouvrez `App registrations` et cliquez sur `New registration`. Donnez-lui un nom, gardez `Accounts in this organizational directory only`, et inscrivez-la. Sa page `Overview` montre les deux ID que demande OneUptime : l'`Application (client) ID` et le `Directory (tenant) ID`.

### Lui permettre de lire les appareils d'Intune

Sous `API permissions`, cliquez sur `Add a permission`, puis `Microsoft Graph`, puis `Application permissions`, et ajoutez `DeviceManagementManagedDevices.Read.All`. Cliquez ensuite sur `Grant admin consent`, ce que seul un administrateur du tenant peut faire. Cette seule autorisation suffit à OneUptime : elle liste les appareils et les applications qu'Intune y a détectées, et ne peut rien modifier.

### Créer un secret client

Sous `Certificates & secrets`, cliquez sur `New client secret`, et copiez sa `Value`, pas son `Secret ID` : Microsoft n'affiche la valeur qu'une fois. Un secret cesse de fonctionner quand il expire : avant cela, créez-en un nouveau et saisissez-le en modifiant la connexion.

### Connecter le tenant Intune

Allez dans **Produits → Ressources → Inventaire**, puis **Appareils gérés**, cliquez sur **Connecter un gestionnaire d'appareils**, et choisissez **Microsoft Intune**. Saisissez l'**ID du tenant**, l'**ID d'application (client)** et le **Secret client**. Si le tenant est dans un cloud du gouvernement américain, choisissez-le comme **Cloud** sous **Plus de champs**. **Connecter** teste l'inscription d'application avant de rien enregistrer : il indique combien d'appareils une lecture importera, ou ce qui ne va pas et comment le corriger.
:::

Un appareil contacte Intune environ toutes les huit heures, et son dernier contact est la dernière fois qu'il l'a fait : un appareil qui ne l'a pas fait depuis une journée est **Hors ligne**. Ses applications sont celles qu'Intune y a détectées, que Microsoft Graph ne liste que dans sa version bêta : pour un appareil personnel, les applications gérées par Intune. Les groupes d'Intune sont des groupes Microsoft Entra, que cette autorisation ne lit pas, donc le groupe d'un appareil est sa catégorie d'appareil. Rien n'est lu sur l'utilisateur d'un appareil.

Intune nomme un appareil comme son propriétaire l'a appelé, donc deux appareils peuvent porter le même nom : chaque iPhone que personne n'a renommé s'appelle `iPhone`. L'inventaire place le numéro de série derrière un nom que porte aussi un autre appareil, quel que soit le gestionnaire d'appareils dont ils viennent : `iPhone (F2LXK1ABCD)`. Dès qu'aucun autre appareil ne porte ce nom, l'appareil reprend son nom seul.

Pour recevoir une alerte quand un appareil cesse de contacter Intune, cliquez sur **Configurer des alertes** sur la ligne de la connexion et créez **Intune Device Stopped Checking In**. Il ouvre une alerte pour chaque appareil qui n'a pas contacté Intune depuis plus d'une journée, au nom de l'appareil. Un ordinateur portable éteint pendant un week-end se lit de la même façon : relevez le seuil du moniteur si une journée est trop courte pour les vôtres. **Intune Security Patch Out of Date** alerte pour chaque appareil Android dont le niveau de correctif de sécurité date de plus de 90 jours, comme le modèle d'Esper. **Intune Low Battery**, **Intune Storage Nearly Full** et **Intune Connection Stopped Reading** alertent comme les modèles d'Esper. Intune ne connaît que la batterie d'un iPhone ou d'un iPad, telle qu'elle était à son dernier contact, donc **Intune Low Battery** alerte sur ceux-là.

## Importer des appareils depuis Workspace ONE UEM

Connectez un serveur Workspace ONE UEM, et chaque appareil qu'il gère figure dans l'inventaire : ses iPhone, iPad, Mac, PC Windows, appareils Android et machines Linux. Chaque appareil est un hôte, avec ce que Workspace ONE sait de lui : son groupe organisationnel, son système d'exploitation et sa version, son modèle, son numéro de série et son IMEI, sa conformité, son inscription et son type de propriété, sa batterie, son stockage et sa mémoire, et ses applications. Workspace ONE n'envoie rien de lui-même, donc OneUptime le lit selon une planification : les appareils toutes les 15 minutes, et les applications de chaque appareil toutes les 6 heures.

:::steps
### Créer un rôle en lecture seule

Dans la console Workspace ONE UEM, allez dans `Accounts`, puis `Administrators`, puis `Roles`, et cliquez sur `Add Role`. Sous `API`, puis `REST`, sélectionnez `Read` pour `Devices` et pour `Apps`, et rien d'autre. Ce rôle suffit à OneUptime : il liste les appareils et leurs applications, et ne peut rien modifier.

### Créer un client OAuth

Allez dans `Groups & Settings`, puis `Configurations`, puis `OAuth Client Management`, et cliquez sur `Add`. Choisissez le groupe organisationnel dont OneUptime lit les appareils, et donnez au client le rôle que vous avez créé. Copiez son `Client ID` et son `Client Secret` : Workspace ONE n'affiche le secret qu'une fois.

### Connecter le serveur

Allez dans **Produits → Ressources → Inventaire**, puis **Appareils gérés**, cliquez sur **Connecter un gestionnaire d'appareils**, et choisissez **Workspace ONE UEM**. Saisissez l'**URL de l'API REST**, qu'affiche `Groups & Settings`, `All Settings`, `System`, `Advanced`, `API`, `REST API`, par exemple `https://as1234.awmdm.com`. Gardez **Client OAuth** sous **Se connecter avec**, saisissez l'**ID client** et le **Secret client**, et choisissez la **Région** du service de jetons de votre centre de données. **Connecter** teste le client avant d'enregistrer quoi que ce soit : il indique combien d'appareils une lecture importera, ou ce qui ne va pas et comment le corriger. Un identifiant enregistré n'est jamais envoyé qu'à l'adresse pour laquelle il a été saisi : modifier la région le redemande.
:::

Un serveur Workspace ONE sur site n'a pas de service de jetons : choisissez **Compte administrateur** sous **Se connecter avec**, et saisissez le **Nom d'utilisateur** et le **Mot de passe** d'un administrateur doté du rôle en lecture seule, ainsi que la **Clé API REST** issue des mêmes paramètres REST API, où l'authentification de base doit être autorisée. OneUptime Cloud ne lit que les serveurs sur l'internet public : un serveur sur un réseau privé est donc lu par un OneUptime auto-hébergé.

Un appareil contacte Workspace ONE à son propre rythme, un iPhone à plusieurs heures d'intervalle, donc un appareil qui ne l'a pas fait depuis une journée est **Hors ligne**. Un appareil qui n'est plus inscrit est laissé de côté. Un appareil est nommé par le nom qu'il déclare, pas par son nom convivial, que Workspace ONE compose à partir du nom de son utilisateur, et rien n'est lu sur l'utilisateur d'un appareil. Chaque requête compte dans le quota d'API quotidien du tenant, donc une lecture lit les applications d'au plus 25 appareils, et la lecture suivante celles des suivants.

Une application ou l'Agent Android qui envoie de la télémétrie depuis un appareil ne forme qu'un seul élément avec lui, grâce au numéro de série de l'appareil : définissez le paramètre `device_serial` de l'Agent Android sur la valeur de recherche `{DeviceSerialNumber}` dans sa configuration gérée.

Pour recevoir une alerte quand un appareil cesse de contacter Workspace ONE, cliquez sur **Configurer des alertes** sur la ligne de la connexion et créez **Workspace ONE Device Stopped Checking In**. Il ouvre une alerte pour chaque appareil qui n'a pas contacté Workspace ONE depuis plus d'une journée, au nom de l'appareil. **Workspace ONE Security Patch Out of Date** alerte pour chaque appareil Android dont le niveau de correctif de sécurité date de plus de 90 jours, comme le modèle d'Esper. **Workspace ONE Low Battery**, **Workspace ONE Storage Nearly Full** et **Workspace ONE Connection Stopped Reading** alertent comme les modèles d'Esper. Un appareil que Workspace ONE dit sur secteur, sur son chargeur ou sa station d'accueil, est laissé de côté par **Workspace ONE Low Battery**, et une alerte qu'il avait ouverte est résolue.

## Importer des appareils depuis SOTI MobiControl

Connectez un serveur SOTI MobiControl, dans le cloud de SOTI ou sur site, et chaque appareil qu'il gère figure dans l'inventaire : ses appareils Android durcis, téléphones, tablettes et scanners, ses iPhone, iPad et Mac, et ses ordinateurs Windows et Linux. Chaque appareil est un hôte, avec ce que MobiControl sait de lui : son groupe d'appareils, son système d'exploitation et sa version, son modèle, son numéro de série et son IMEI, sa conformité, son agent, sa batterie, son stockage et sa mémoire, et ses applications installées. MobiControl n'envoie rien de lui-même, donc OneUptime le lit selon une planification : les appareils toutes les 15 minutes, et les applications de chaque appareil toutes les 6 heures.

:::steps
### Créer un utilisateur MobiControl en lecture seule

Dans la console web MobiControl, ajoutez un utilisateur propre à MobiControl, pas un utilisateur SOTI Identity. Autorisez `Web Console Access` et `View Installed Applications` dans ses autorisations générales et rien d'autre, et donnez-lui `View Groups` sur les groupes d'appareils que lit OneUptime. Cet utilisateur suffit à OneUptime : il peut voir les appareils et leurs applications, et ne peut rien modifier.

### Créer un client API

Dans la console web, allez dans `Global Settings`, puis `Services`, puis `API Client`, et ajoutez-en un. Copiez son `Client ID` et son `Client Secret` : MobiControl n'affiche le secret qu'une fois. Sur un serveur antérieur à MobiControl 2024.0, créez-le sur le serveur lui-même avec `MCAdmin.exe APIClientAdd -n:OneUptime`.

### Connecter le serveur MobiControl

Allez dans **Produits → Ressources → Inventaire**, puis **Appareils gérés**, cliquez sur **Connecter un gestionnaire d'appareils**, et choisissez **SOTI MobiControl**. Saisissez le **Serveur**, l'adresse de votre console web sans `/MobiControl`, par exemple `https://acme.mobicontrolcloud.com`, puis l'**ID client** et le **Secret client** du client API, puis le **Nom d'utilisateur** et le **Mot de passe** de l'utilisateur. **Connecter** teste la connexion avant d'enregistrer quoi que ce soit : il indique combien d'appareils une lecture importera, ou ce qui ne va pas et comment le corriger.
:::

Un agent MobiControl garde une connexion permanente avec son serveur, donc un appareil dont l'agent est connecté est en ligne, et un appareil dont l'agent n'est plus connecté depuis 30 minutes est **Hors ligne**. Un iPhone, un iPad ou un Mac se manifeste via le service push d'Apple, à plusieurs heures d'intervalle, et est **Hors ligne** après une journée. Un appareil qu'un administrateur a désactivé est **Désactivé**, et un appareil en cours de désinscription est laissé de côté. OneUptime Cloud ne lit que les serveurs sur l'internet public : un serveur sur un réseau privé est donc lu par un OneUptime auto-hébergé. Rien n'est lu sur l'utilisateur d'un appareil.

Une application ou l'Agent Android qui envoie de la télémétrie depuis un appareil ne forme qu'un seul élément avec lui, grâce au numéro de série de l'appareil : définissez le paramètre `device_serial` de l'Agent Android sur la macro `%SERIALNUM%` dans sa configuration gérée.

Pour recevoir une alerte quand un appareil cesse de se manifester, cliquez sur **Configurer des alertes** sur la ligne de la connexion et créez **SOTI Device Stopped Checking In** et **SOTI Apple Device Stopped Checking In**. Le premier ouvre une alerte pour chaque appareil Android, Windows ou Linux dont l'agent n'est plus connecté depuis plus d'une heure, le second pour chaque appareil Apple qui ne s'est pas manifesté depuis plus d'une journée, chacune au nom de l'appareil. **SOTI Security Patch Out of Date** alerte pour chaque appareil Android dont le niveau de correctif de sécurité date de plus de 90 jours, comme le modèle d'Esper. **SOTI Low Battery**, **SOTI Storage Nearly Full** et **SOTI Connection Stopped Reading** alertent comme les modèles d'Esper. Un appareil Android que MobiControl dit en charge est laissé de côté par **SOTI Low Battery**, et une alerte qu'il avait ouverte est résolue.

## Ajouter quelque chose à la main

Ajoutez un élément pour quelque chose que OneUptime ne verra jamais de lui-même, afin qu'une dépendance aboutisse à quelque chose de réel et que la chose puisse porter vos champs personnalisés.

:::steps
### Ouvrir Tous les éléments

Allez dans **Produits → Ressources → Inventaire**, puis **Tous les éléments**.

### Ajouter l'élément

Cliquez sur **Ajouter : Élément**. Choisissez son **Type**, donnez-lui un **Nom**, et éventuellement une **Description**. Le nom et le type forment ensemble l'identité de l'élément, donc deux éléments du même type ne peuvent pas porter le même nom.

### Remplir ses champs personnalisés

Ouvrez le nouvel élément. Sa source indique **Ajouté par vous**, et sa page **Champs personnalisés** accueille les valeurs que votre projet suit.
:::

Vous pouvez ajouter trois types à la main :

- `external.service` (**Service externe**) : une API tierce ou une dépendance logicielle en tant que service.
- `external.database` (**Base de données externe**) : une base de données qui n'est pas un serveur que OneUptime peut modéliser. Un serveur de base de données, auto-hébergé ou géré, de PostgreSQL à Snowflake, se crée plutôt sous **Bases de données → Créer : Base de données** ([Bases de données](/docs/telemetry/databases)) : cet enregistrement rejoint les traces, les conteneurs et les métriques du moteur qui nomment la même adresse, ce que ne fait jamais un élément d'inventaire, et ajouter le même serveur des deux façons laisse deux enregistrements non liés.
- `appliance` (**Appliance**) : du matériel ou un logiciel sans agent.

Cette restriction évite les doublons. Un élément créé à la main d'un type que OneUptime peut observer, comme un hôte, serait identifié par le nom que vous avez saisi, tandis que l'élément découvert pour la même machine l'est par les attributs qu'elle déclare. Les deux ne se rejoindraient jamais, et le même hôte figurerait deux fois dans votre liste, pour de bon.

## Archiver plutôt que supprimer

L'archivage retire un élément de la liste tout en lui laissant son identité, son historique et ses valeurs de champs personnalisés. Il dit : j'ai vu ceci, et je ne le veux pas dans ma liste. Un élément archivé continue de collecter de la télémétrie.

| Source | Archiver | Supprimer |
| --- | --- | --- |
| **Découvert** | Reste archivé. | Revient avec le prochain lot de sa télémétrie. |
| **Répliqué** | Reste archivé. | Revient avec la prochaine copie. Supprimez plutôt l'enregistrement d'origine. |
| **Ajouté par vous** | Reste archivé. | Disparaît pour de bon. |

Pour archiver des éléments, sélectionnez-les dans **Tous les éléments** et archivez-les en une fois, ou ouvrez un élément et utilisez la carte **Archiver** de sa page **Paramètres**. Les éléments archivés se trouvent sous **Inventaire → Avancé → Archivé**, où vous pouvez les sélectionner et les désarchiver.

> [!NOTE]
> OneUptime ne supprime jamais un élément qui contient quelque chose que vous avez écrit : des valeurs de champs personnalisés, une description ou une relation ajoutée par l'API. C'est la seule copie et il n'y a pas d'annulation, donc quand l'enregistrement de l'élément est supprimé ou que sa télémétrie s'arrête, l'élément est archivé au lieu d'être supprimé. Vous le trouverez sous **Avancé → Archivé** avec tout ce que vous avez saisi, jusqu'à ce que vous le supprimiez.

## Relations et topologie

OneUptime relie les éléments par des relations orientées à mesure qu'il les observe. **Inventaire → Topologie** les dessine, et la page **Connexions** d'un élément liste les siennes. Voir [Topologie](/docs/telemetry/topology).

| Relation | Par exemple |
| --- | --- |
| `runs-on` | Un pod tourne sur un nœud ; une machine virtuelle tourne sur son hôte. |
| `member-of` | Un pod, un nœud ou un espace de noms est membre d'un cluster. |
| `hosted-on` | Un service est hébergé sur un hôte. |
| `part-of` | Un pod fait partie de son déploiement. |
| `depends-on` | Un service en appelle un autre, d'après les spans qui passent de l'un à l'autre. |

## Prochaines étapes

:::cards
- [Champs personnalisés de l'inventaire](/docs/inventory/custom-fields): Suivre numéros de série, dates de garantie, propriétaires et statut de cycle de vie.
- [Exporter vers une CMDB](/docs/inventory/cmdb-sync): Importer le catalogue dans votre propre système de référence.
- [Bases de données](/docs/telemetry/databases): Surveiller les serveurs de bases de données qu'utilisent vos services.
:::
