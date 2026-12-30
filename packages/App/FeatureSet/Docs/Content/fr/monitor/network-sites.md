# Sites réseau (agrégation de santé et disponibilité)

Un site réseau est un lieu : une région, un marché, un franchisé, un centre de distribution, un magasin. Les sites s'imbriquent les uns dans les autres, les équipements réseau et les moniteurs y sont rattachés, et OneUptime agrège leur santé en remontant l'arborescence, si bien qu'un seul statut sur une région répond à la question « y a-t-il un problème quelque part ? ».

Retrouvez-les sous **Réseau → Sites**, et sur une carte sous **Réseau → Carte**. Cette page précise comment le statut d'un site est déduit de ce qui se trouve en dessous, ce que signifie sa disponibilité, et comment la maintenance planifiée modifie les deux.

:::cards
- [Ajouter un site](#ajouter-un-site): Trois étapes, ou un fichier CSV pour tout un parc.
- [Rattacher des moniteurs à un site](#moniteurs-dun-site): Le serveur et les caisses d'un magasin comptent aussi, pas seulement son réseau.
- [Définir les valeurs par défaut de surveillance](#valeurs-par-défaut-de-surveillance): Une sonde et des identifiants pour chaque équipement d'un site.
- [Choisir comment la santé est agrégée](#comment-la-santé-dun-parent-est-calculée): Le pire statut pour un magasin, une proportion pour une région.
- [Lire la disponibilité](#disponibilité): Ce que comptent les pourcentages, jour après jour.
:::

## Fonctionnement

```mermaid title="La santé remonte l'arborescence des sites"
flowchart BT
    Devices1["Équipements<br/>et moniteurs<br/>du magasin 1"]
    Devices2["Équipements<br/>et moniteurs<br/>du magasin 2"]
    Devices3["Équipements<br/>et moniteurs<br/>du magasin 3"]
    Store1["Magasin 1<br/>pire<br/>statut"]
    Store2["Magasin 2<br/>pire<br/>statut"]
    Store3["Magasin 3<br/>pire<br/>statut"]
    MarketA["Marché A<br/>part<br/>hors service"]
    MarketB["Marché B<br/>part<br/>hors service"]
    Region["Région<br/>part<br/>hors service"]
    Devices1 --> Store1
    Devices2 --> Store2
    Devices3 --> Store3
    Store1 --> MarketA
    Store2 --> MarketA
    Store3 --> MarketB
    MarketA --> Region
    MarketB --> Region
```

Le statut de chaque site vient de chaque équipement et de chaque moniteur de son sous-arbre, jugé selon la [politique d'agrégation](#comment-la-santé-dun-parent-est-calculée) du site. La disponibilité d'un site vient de sa propre chronologie de statut, et une [fenêtre de maintenance](#maintenance-planifiée-pour-les-sites-réseau) sur un site retire ce qui s'y trouve du vote au-dessus de lui.

## La hiérarchie

Les sites forment une arborescence. Chaque site a un **Type de site** et un site parent facultatif. Les types de site sont la liste propre au projet, sous **Réseau → Paramètres → Types de site**, et un nouveau projet commence avec Account Type, Region, Franchisee, Market et Unit, dans cet ordre en partant du haut, plus Data Center et Other. Les types forment leur propre hiérarchie (**Type de site parent**), qui décide quels sites peuvent être le parent d'un site. Un type marqué **Niveau unité** est le dernier niveau de votre parc, le magasin ou l'agence : ses sites contiennent des équipements et des moniteurs, pas d'autres sites.

Le type, le nom, la description, le parent et l'emplacement d'un site se modifient à un seul endroit : la carte **Paramètres du site** de la page **Paramètres** du site. L'aperçu du site les affiche avec un lien **Modifier dans les paramètres**, et la liste **Sites** ajoute des sites mais ne les modifie pas.

Les sites qui ne contiennent rien partent en une fois : **Supprimer les sites vides**, dans le menu en haut de la liste **Sites**, liste chaque site sans équipements ni moniteurs (archivés compris), sans sites en dessous et sans point de terminaison, lien, règle ou événement de maintenance qui l’utilise. Il nomme les dix premiers et supprime, une fois que vous confirmez, exactement les sites listés : un site qui reçoit un équipement ou un moniteur entre-temps est conservé. Il est réservé à qui peut supprimer des sites.

La carte **Hiérarchie** en haut de la page **Sites** dessine l'arbre. Elle reste repliée jusqu'à ce que vous cliquiez sur **Afficher la hiérarchie**, et reste affichée la fois suivante si vous la laissez affichée. Elle liste d'abord les sites du premier niveau, cinquante à la fois, et les sites enfants d'un site une fois que vous l'ouvrez. **Rechercher des sites par nom** trouve un site n'importe où dans l'arbre et ouvre les sites au-dessus de lui, et **Masquer les sites sans équipements ni moniteurs** écarte chaque site qui n'en a aucun, ni en lui ni en dessous.

Un équipement ou un moniteur est rattaché à un seul site à la fois. Le sous-arbre d'un site, c'est le site lui-même plus chaque site en dessous, et la santé du site est agrégée à partir des équipements et des moniteurs de ce sous-arbre, si bien qu'une région sans rien en propre a quand même un statut, parce que les unités en dessous en ont un.

> [!NOTE]
> Une agrégation est recalculée quand le statut d'un équipement ou d'un moniteur change, quand l'un d'eux change de site, quand un site est déplacé dans l'arborescence, et par un balayage toutes les cinq minutes qui rattrape les cas où seul le passage du temps a changé la réponse.

## Ajouter un site

:::steps
### Commencer un nouveau site
Allez dans **Réseau → Sites** et cliquez sur **Ajouter : Site**.

### Dire ce qu'est le site
À l'étape **Détails du site**, choisissez le **Type de site** (le genre de lieu : une région, un magasin, un centre de données) et saisissez un **Nom**. Le **Code du site**, la description, l'adresse postale, et la latitude et la longitude qui placent le site sur la carte sont repliés sous **Plus de champs** : remplissez-les maintenant ou plus tard. Un code de site est un code court, comme un numéro de magasin ou d'établissement (`1216`) ; les [règles de nommage](/docs/monitor/network-device-monitor#nommer-les-équipements-selon-votre-convention-de-nommage) l'insèrent dans le nom des équipements avec `{site.code}`.

### Le placer dans l'arborescence
À l'étape **Hiérarchie**, choisissez le **Site parent** si le site se trouve sous un autre. Laissez-le vide pour garder le site au premier niveau.

### Définir ses valeurs par défaut
À l'étape **Valeurs par défaut de surveillance**, choisissez la [sonde et le profil d'identifiants par défaut](#valeurs-par-défaut-de-surveillance) des équipements ajoutés au site, puis cliquez sur **Ajouter : Site**.
:::

Sur la page **Sites enfants** d'un site, **Ajouter : Site enfant** ne demande que le type et le nom, sur une page avec l'emplacement replié, et place le nouveau site sous celui-ci.

### Importer des sites depuis un fichier CSV

Pour faire entrer tout un parc d'un coup, ouvrez le menu en haut de la liste **Sites** et cliquez sur **Importer depuis un CSV**. Le fichier a besoin d'une ligne d'en-tête ; les colonnes peuvent être dans n'importe quel ordre et leurs noms ne tiennent pas compte de la casse :

```csv title="sites.csv"
name,siteType,parentName,address,latitude,longitude
North,Region,,,,
Leeds,Market,North,,,
Store 0660,Unit,Leeds,"1 High Street, Leeds",53.7997,-1.5492
```

- `name` et `siteType` sont obligatoires. `siteType` doit être l'un des types de site du projet.
- `parentName` nomme le site parent, qui peut figurer dans le même fichier : les lignes sans parent, ou avec un parent qui existe déjà, passent en premier, puis leurs enfants. Laissez-le vide pour un site de premier niveau.
- Une ligne dont le parent est introuvable est ignorée, et les résultats la signalent. **Aperçu de l'import** montre ce que le fichier va créer avant que quoi que ce soit ne soit écrit.

## Modifier de nombreux sites à la fois

Une importation d'une organisation Meraki ajoute un site pour chacun de ses réseaux, tous au premier niveau. Vous ne les ouvrez pas un par un : sélectionnez-les dans la liste **Sites**, en cochant des lignes ou en sélectionnant tous les sites qui correspondent aux filtres, et ouvrez **Actions groupées**.

| Action | Ce qu'elle fait |
| --- | --- |
| **Définir le site parent** / **Retirer le site parent** | Déplace chaque site sélectionné sous le site que vous choisissez, avec tous les sites situés en dessous, où il compte dans la santé de ce site. **Retirer le site parent** les déplace au premier niveau. Un site a besoin d'un type pour se placer sous un autre, et un site ajouté par une importation Meraki n'en a pas : quand certains des sites sélectionnés n'ont pas de type, la boîte de dialogue demande le type qu'ils reçoivent, et les autres gardent le leur. |
| **Définir la sonde par défaut** / **Retirer la sonde par défaut** | Définit la [sonde par défaut](#valeurs-par-défaut-de-surveillance) de chaque site sélectionné, pour les équipements qui y seront ajoutés plus tard. Les équipements déjà présents gardent leurs sondes. |
| **Ajouter des étiquettes** / **Retirer des étiquettes** | Les étiquettes regroupent les sites pour que vous puissiez les filtrer et les sélectionner ensemble. Elles ne décident pas de qui peut voir un site. |
| **Ajouter un propriétaire** / **Retirer un propriétaire** | Les propriétaires d'un site possèdent l'alerte qu'il déclenche lorsqu'il est défaillant. La page **Propriétaires** d'un site les liste. |

Chaque action est une boîte de dialogue et un enregistrement pour toute la sélection, et chaque site passe par les mêmes vérifications qu'une modification sur sa propre page Paramètres. Quand une action se termine, elle indique combien de sites ont changé, lesquels ont échoué et pourquoi (un site ne peut aller ni sous lui-même ni sous un site situé en dessous, ni sous un site d'un type qui ne contient que des équipements), et lesquels elle n'a pas changés et pourquoi : un site déjà sous ce parent, ou le site choisi comme parent.

## Moniteurs d'un site

Un magasin est plus que son réseau. Le serveur sous le comptoir, les caisses et le site web ont chacun leur moniteur : rattachez-les au site, et leur statut compte à côté de ses équipements. Un magasin dont le routeur répond alors que son serveur est hors service n'apparaît plus en vert.

| Où | Ce que vous faites |
| --- | --- |
| La page **Moniteurs** du site | **Ajouter des moniteurs** rattache au site des moniteurs que vous avez déjà, **Créer un moniteur** en crée un nouveau sur place, et **Retirer du site** en retire un. |
| Le moniteur | Choisissez son **Site réseau** sous **Plus de champs** à la création, ou plus tard dans la carte **Détails du moniteur** de sa vue d'ensemble. |
| La liste **Moniteurs** | Sélectionnez des moniteurs, puis choisissez **Définir le site réseau** ou **Retirer du site réseau** dans **Actions groupées**. Le filtre **Site réseau** montre les moniteurs des sites que vous choisissez. |

Un moniteur de n'importe quel type peut être rattaché à un site, à un seul à la fois. Un moniteur qui dit seulement si un équipement réseau répond n'est pas compté à côté de cet équipement, pour qu'une panne ne fasse qu'une voix : voir [Ce qui vote](#ce-qui-vote).

La vue d'ensemble du site compte ses moniteurs dans une tuile à côté de ses équipements. Cliquez sur le nombre de ceux qui sont hors ligne pour voir lesquels, et ce qui a fixé leur statut. L'infobulle de la carte dit la même chose en une ligne, par exemple « 2 équipements · 1 sur 4 moniteurs hors ligne ». Qui ne peut pas lire les moniteurs voit le statut du site sans eux.

Les métriques qu'un moniteur écrit portent son site sous `siteId`, `siteName` et `siteCode`, [comme celles d'un équipement](/docs/monitor/network-device-monitor#les-équipements-par-site-dans-les-graphiques), si bien qu'un graphique peut réunir les deux.

> [!NOTE]
> **Site réseau** est proposé dans les projets qui utilisent Réseau : ceux qui ont un site ou un équipement réseau.

## La carte

**Réseau → Carte** montre vos sites sur une carte, cadrée là où ils se trouvent ; cliquez sur un site pour descendre dedans. Un site qui a des sites en dessous les montre, sur la carte et sous forme de graphe des liens entre eux. Un site sans sites en dessous mais avec ses propres équipements, ou un site dont le type est de niveau unité, ouvre la topologie en direct de ces équipements.

La couleur d'un marqueur dit comment vont les sites qu'il représente :

| Couleur | Un site, ou plusieurs proches les uns des autres | Un groupe, comme une région |
| --- | --- | --- |
| Vert | Tous les sites qui ont un statut sont opérationnels. | Toutes les unités qui ont un statut sont opérationnelles. |
| Ambre | Au moins un est en état dégradé, aucun n'est hors ligne. | Des unités sont hors ligne ou en état dégradé, mais moins de la moitié sont hors ligne. |
| Rouge | Au moins un est hors ligne. | Au moins la moitié des unités qui ont un statut sont hors ligne. |
| Gris | Aucun n'a encore de statut. | Aucune unité n'a encore de statut. |

Un site ou une unité qui n'a pas encore de statut n'a pas été vérifié, ce qui n'est pas un signe de problème : il ne change jamais la couleur d'un marqueur qui en représente aussi d'autres, et l'infobulle du marqueur dit combien il y en a. Le [widget Carte du réseau](/docs/dashboards/widgets#carte-du-réseau) d'un tableau de bord colore ses marqueurs de la même façon, chacun représentant les sites proches les uns des autres.

Un projet sans sites a quand même une carte : la carte montre alors la topologie de ses équipements, et regrouper les équipements en sites les place sur la carte selon leur emplacement.

## Valeurs par défaut de surveillance

Un site est aussi l'endroit où vous dites, une fois, comment ses équipements sont surveillés. **Modifier les paramètres** sur la carte **Paramètres du site** a une étape **Valeurs par défaut de surveillance** avec deux champs :

| Paramètre | Effet |
| --- | --- |
| **Sonde par défaut** | La sonde qui pingue les équipements de ce site, et les interroge par SNMP quand ils ont des identifiants. Un équipement créé dans le site sans sonde propre la reprend, de même qu'un équipement déplacé dans le site sans sonde. |
| **Profil d'identifiants SNMP par défaut** | Le [profil d'identifiants](/docs/monitor/network-device-monitor#identifiants-snmp-et-profils-didentifiants) avec lequel les équipements de ce site sont interrogés quand ni l'équipement ni son propre profil n'ont d'identifiants. |

Définissez les deux sur un site et un nouvel équipement peut y être ajouté par sa seule adresse : il est pingué dès sa première interrogation et interrogé dès sa première interrogation.

Les deux se comportent différemment, à dessein :

- La sonde est copiée sur l'équipement quand celui-ci est créé dans le site ou y est déplacé. Changer plus tard la sonde par défaut d'un site ne déplace pas les équipements qui en ont déjà une : quelle sonde peut joindre un équipement est un fait du réseau, pas une préférence à réécrire en masse depuis un formulaire de site.
- Le profil d'identifiants est lu en direct, à chaque interrogation. Définissez-en un sur un site et chaque équipement sans identifiants qui s'y trouve commence à être interrogé à sa prochaine interrogation, sans modification par équipement ; retirez-le et ils redeviennent seulement pingués.

Ils ne descendent pas non plus aussi loin dans l'arborescence :

- La sonde descend toute l'arborescence. Un équipement qui arrive dans un site sans sonde par défaut prend celle de l'ancêtre le plus proche, si bien qu'une sonde définie sur une région couvre chaque marché et chaque unité en dessous, et qu'un marché qui nomme la sienne l'emporte pour son sous-arbre.
- Le profil d'identifiants n'est lu que depuis le site propre de l'équipement. Un équipement dans une unité ne reprend pas un profil défini sur sa région : définissez-le donc sur les sites auxquels les équipements sont réellement rattachés.

## Comment la santé d'un parent est calculée

Chaque site choisit l'une de deux politiques d'agrégation, dans la carte **Agrégation de santé** de sa page **Paramètres** (**Politique d'agrégation**).

### Pire statut (par défaut)

Le pire statut qu'un équipement ou un moniteur du sous-arbre rapporte devient le statut du site. La gravité d'un statut vient de sa priorité en tant que statut de moniteur : les statuts d'un nouveau projet sont Operational (1), Degraded (2) et Offline (3), et plus haut est pire. Un seul équipement ou moniteur hors ligne met le site hors ligne, quel que soit le nombre de ceux qui vont bien à côté.

C'est la bonne réponse pour une unité. Quatre commutateurs et un pare-feu dans un même bâtiment ne sont pas indépendants : si l'un d'eux s'éteint, il y a un problème à cette adresse, et le diluer dans une moyenne masque une vraie panne.

C'est en général la mauvaise réponse pour une région de plus de quatre cents magasins. Un seul commutateur éteint dans le magasin 12 000 fait passer toute la région hors ligne : vrai au sens le plus étroit, et inutile dans tous les sens pratiques, car la région est alors rouge dès qu'un magasin quelque part a un problème, et ne vous apprend plus rien.

### Pourcentage hors service

Le statut du site est déterminé par la part des équipements et des moniteurs du sous-arbre, comptés ensemble, qui rendent compte et ne sont pas dans un statut opérationnel :

| Part hors service | Statut du site |
| --- | --- |
| 0% | Operational |
| Plus de 0%, sous le seuil | Degraded : le statut du projet qui n'est ni opérationnel ni hors ligne, ou Offline quand le projet n'en a pas |
| Au seuil ou au-dessus | Offline |

Le seuil se définit par site, en **Seuil hors ligne (%)**, et vaut 50 par défaut.

Rien de hors service, c'est Operational, si bas que soit le seuil : un seuil de 0 signifie « la moindre panne met le site hors ligne », pas « une région saine est hors ligne ».

### Ce qui vote

Les deux politiques s'accordent sur ce point, et il compte plus qu'il n'y paraît :

- Les équipements archivés ne votent jamais. Ils sont mis hors service : ils gardent leur site mais sont laissés de côté.
- Les équipements qui n'ont encore jamais rien rapporté ne votent jamais. Un équipement qui attend sa première interrogation n'est pas la preuve d'une panne : il sort donc des deux côtés de la proportion, et une région à moitié intégrée est notée sur la moitié qui a répondu.
- Un équipement que personne n'interroge, parce que son interrogation est désactivée ou qu'il n'a pas de sonde, ne vote pas non plus : ce que sa dernière interrogation a vu ne dit rien du présent. Il vote de nouveau après sa première interrogation, dès que quelque chose l'interroge à nouveau.
- Un équipement interrogé par sonde, le cas normal, vote avec le résultat de sa dernière interrogation : joignable par ping ou par SNMP, et non selon l'ancienneté de son dernier succès. Un équipement qui répond au ping alors que son parcours SNMP échoue est joignable et vote comme tel ; le site se dit joignable, et la ligne de l'équipement indique **SNMP failing** pour que quelqu'un répare les identifiants.
- Un équipement adossé à un moniteur, passé en remplacement par un moniteur lié sur sa page Paramètres, vote avec le statut du moniteur qui lui est lié, car rien ne l'interroge. Sans moniteur lié, il n'a jamais rien rapporté et ne vote pas du tout.
- Un équipement adossé à un moniteur dont le moniteur n'est pas vérifié, parce que sa surveillance est désactivée ou qu'il est archivé, ne vote pas non plus : le statut de ce moniteur n'est que ce que sa dernière vérification a vu. L'équipement est **En attente**, avec **Surveillance désactivée** ou **Moniteur archivé** à côté, jusqu'à ce que la surveillance du moniteur soit réactivée ou qu'il soit désarchivé.
- Un moniteur du site vote avec son propre statut. Un moniteur archivé, ou dont la surveillance est désactivée, ne vote pas : son statut n'est que ce que sa dernière vérification a vu.
- Un moniteur qui dit seulement si un équipement réseau répond ne vote pas là où cet équipement compte, pour qu'une panne ne fasse qu'une voix. C'est le moniteur lié à un équipement, un moniteur Équipement réseau qui le surveille, et un moniteur Ping ou IP ajouté ou créé pour lui. Un moniteur d'un port ou d'un site web sur le même équipement vote pour lui-même : il peut être hors service alors que l'équipement répond.
- Un moniteur couvert par un événement de maintenance en cours ne vote pas avant la fin de l'événement.

Un moniteur Équipement réseau sur un équipement interrogé par sonde ne change pas sa façon de voter. Un moniteur avec un critère « interface hors service, donc Offline » mettrait Offline sur un commutateur qui répond à chaque ping, et un seul port éteint ferait virer tout un site au rouge alors que chaque ligne d'équipement en dessous indique Up : le site contredirait la liste qu'il résume. Pour un équipement interrogé, c'est l'interrogation qui fait foi pour sa santé ; le moniteur est là pour déclencher des incidents.

### Choisir une politique

Un bon point de départ pour un parc de franchises :

| Niveau | Politique | Pourquoi |
| --- | --- | --- |
| Unité ou magasin | Pire statut | Un équipement ou un moniteur hors service, c'est un site en difficulté. |
| Marché | Proportion, seuil d'environ 50% | Un marché dont la moitié des magasins est hors service est hors service. |
| Région | Proportion, seuil de 25% à 50% | La panne d'un seul magasin rend la région Degraded, pas Offline, et elle passe Offline quand quelque chose de systémique se produit. |

La politique se définit par site : vous pouvez donc donner la politique de proportion aux régions et laisser tout ce qui est en dessous sur la valeur par défaut.

## Disponibilité

Chaque site a une chronologie de statut : une ligne par changement de son statut agrégé, ouverte quand le statut change et fermée quand il change de nouveau. La disponibilité en est déduite :

- Le temps passé dans un statut non marqué comme opérationnel est de l'indisponibilité.
- Les lignes qui se chevauchent sont fusionnées, aucune seconde ne compte donc deux fois.
- Le temps qu'aucune ligne ne couvre compte comme disponible. La chronologie ne reçoit des lignes qu'une fois qu'une agrégation a eu lieu, et l'absence de preuve n'est pas une panne.
- Une ligne encore ouverte court jusqu'à la fin de la période mesurée.

Degraded n'est pas opérationnel, il compte donc aussi comme indisponible. Quelle que soit la politique, la disponibilité d'un site est donc la part du temps pendant laquelle rien de ce qui rend compte en dessous n'était hors service : la politique change le statut qu'affiche une panne partielle, Degraded ou Offline, pas le fait qu'elle compte.

Un site sans aucune ligne de chronologie affiche `—` au lieu de 100% : un site pour lequel aucune agrégation n'a jamais eu lieu n'est pas surveillé, il n'est pas parfait.

### Disponibilité quotidienne

À côté du chiffre sur 30 jours, l'aperçu de chaque site affiche **Disponibilité (24 h)**, et sa page **Chronologie de statut** montre les dernières 24 heures, 7, 30 et 90 jours, ainsi qu'une barre par jour pour les 30 derniers.

Une moyenne sur 30 jours ne peut pas montrer un mauvais jour. Une journée complète de panne dans une période de 30 jours coûte 3.3 points, si bien qu'un site éteint pendant tout un mardi affiche encore 96.7% pour le mois, un chiffre qui ressemble à un arrondi. Les barres quotidiennes placent les mêmes données là où un mauvais jour est une mauvaise barre.

Les jours sont des tranches glissantes de 24 heures qui se terminent maintenant, pas des jours calendaires : les équipements, la personne qui regarde et le serveur peuvent chacun être dans un fuseau horaire différent, et il n'y a pas de « jour » unique sur lequel ils s'accorderaient.

### La disponibilité d'un parent n'est pas une moyenne de celle de ses enfants

La disponibilité d'un parent vient de la propre chronologie du parent, produite par sa politique d'agrégation, et non de la moyenne des pourcentages de ses enfants.

Une moyenne sur les enfants pèse un magasin de deux équipements autant qu'un centre de distribution de deux cents. La propre chronologie d'un parent donne à la place une lecture que l'on peut énoncer en une phrase : la part du temps pendant laquelle rien du tout n'était hors service dans la région. Elle est stricte à dessein : pour une grande région, lisez-la donc avec les barres quotidiennes, et avec le statut, qui dit si une panne partielle était Degraded ou Offline.

## Maintenance planifiée pour les sites réseau

Rattachez des sites à un événement de maintenance sous **Autres ressources affectées**, à l'étape **Ressources affectées** de l'événement, comme vous le feriez pour un hôte. La page **Maintenance planifiée** d'un site liste les événements qui lui sont rattachés, et son bouton **Créer un événement de maintenance** ouvre le formulaire avec le site déjà choisi.

Une fenêtre sur un parent couvre tout ce qui est en dessous : une fenêtre sur une région couvre chaque marché et chaque unité qu'elle contient, y compris les sites créés après la planification de la fenêtre, si bien qu'une bascule d'opérateur régionale n'a pas à énumérer quatre cents magasins.

La couverture ne descend que vers le bas. Une fenêtre sur une unité ne met pas sa région en maintenance : on attend toujours de la région qu'elle soit disponible, et une vraie panne dans une autre unité pendant les mêmes heures continue de compter contre elle.

### Ce que change une fenêtre de maintenance

| Pendant la fenêtre | Ce qui se passe |
| --- | --- |
| Le statut en direct du site | Inchangé. Une unité éteinte pour des travaux planifiés indique toujours Offline sur la carte et dans l'arborescence, avec un badge « In maintenance » à côté : quiconque la regarde doit savoir qu'elle est éteinte. |
| La disponibilité du site | La fenêtre est retirée à la fois de l'indisponibilité et de la période mesurée. Deux heures de maintenance font une journée de 22 heures, et rien dans ces deux heures ne compte dans un sens ou dans l'autre. |
| L'agrégation de santé de ses ancêtres | Les équipements et les moniteurs du sous-arbre en maintenance cessent de voter, si bien que la région ne vire pas au rouge pour une bascule prévue au calendrier. |
| La disponibilité de ses ancêtres | Inchangée, sans rien à corriger, car la panne planifiée n'a jamais atteint leurs chronologies. |

Cette dernière ligne explique pourquoi les ancêtres sont traités en retenant des votes plutôt qu'en retirant la fenêtre de leur disponibilité : la retirer de la période de la région effacerait aussi une vraie panne ailleurs dans la région pendant les mêmes heures.

La disponibilité est corrigée avec le début et la fin déclarés de l'événement, et non avec le moment où un processus l'a fait changer d'état, si bien que le chiffre peut être vérifié à la main avec le calendrier. Un jour entièrement compris dans une fenêtre est dessiné comme de la maintenance dans les barres quotidiennes plutôt que comme un jour parfait, et n'entre pas dans la moyenne.

### Interaction avec les moniteurs

Rattacher un moniteur au même événement fait toujours ce que cela a toujours fait : la surveillance active de ce moniteur est suspendue pendant la fenêtre, et il ne vote pas à son site avant la fin de l'événement. Les deux sont indépendants : rattachez le site pour le sortir de l'agrégation et de sa disponibilité, et rattachez les moniteurs pour qu'ils cessent d'alerter. Une fenêtre sur le site seul ne suspend pas les moniteurs qui s'y trouvent.

## Alertes sur un site

La carte **Alertes** de la page **Paramètres** d'un site a **Alerter en cas de mauvaise santé** : une alerte s'ouvre quand l'agrégation du site passe à un statut non opérationnel, et se résout d'elle-même quand le site se rétablit. **Gravité de l'alerte** définit sa gravité ; laissée vide, c'est la plus grave du projet. Les propriétaires du site, sur sa page **Propriétaires**, possèdent l'alerte.

Elle n'alerte que sur le changement : l'activer pour un site déjà en mauvaise santé arme le prochain changement au lieu d'alerter sur le passé. Degraded n'est pas opérationnel : un site sous la politique de proportion alerte donc dès qu'un des équipements ou des moniteurs qui rendent compte est hors service, comme un site sous la politique du pire statut ; l'alerte reste ouverte, sans seconde alerte, pendant que le site passe de Degraded à Offline et inversement, et son titre nomme le statut que le site a atteint en premier.

Quand plus rien sur un site ne rapporte de statut, parce que l'interrogation de ses équipements est désactivée, qu'ils n'ont pas de sonde, que les moniteurs du site ou ceux derrière ses équipements ont leur surveillance désactivée, sont archivés ou ont été supprimés, ou que tout a été déplacé vers d'autres sites, le site revient à aucun statut au lieu de garder le dernier, et son alerte ouverte se résout avec cette raison comme cause. Un équipement ou un moniteur qui rapporte de nouveau un problème ouvre une nouvelle alerte. La suppression d'un site résout aussi son alerte ouverte.

## Dépannage

:::details Une région est toujours rouge
Le site utilise la politique du pire statut, si bien qu'un seul équipement ou moniteur hors ligne n'importe où en dessous le met hors ligne. Passez la région en **Pourcentage hors service** dans sa carte **Agrégation de santé**, avec un seuil qui correspond à la part de la région qui doit être hors service pour que vous la disiez hors service.
:::

:::details Un site affiche — au lieu d'une disponibilité
Aucune agrégation n'a jamais eu lieu pour le site, il n'a donc aucune ligne de chronologie : il n'est pas surveillé, il n'est pas parfait. Ajoutez des équipements ou des moniteurs au site, ou aux sites en dessous, et la prochaine agrégation commencera sa chronologie.
:::

:::details Un équipement ne compte pas pour son site
Les équipements archivés, et les équipements qui n'ont encore rien rapporté, ne votent jamais. Un équipement adossé à un moniteur sans moniteur lié n'a jamais rien rapporté non plus. Vérifiez le statut de l'équipement : un équipement **En attente** vote après sa première interrogation. Un équipement avec **Surveillance désactivée** ou **Moniteur archivé** à côté vote de nouveau dès que la surveillance de son moniteur est réactivée ou qu'il est désarchivé. Un équipement avec **Interrogation désactivée** ou **Aucune sonde** à côté vote de nouveau après sa première interrogation, dès que son interrogation est réactivée ou qu'il a une sonde.
:::

:::details Un moniteur ne compte pas pour son site
Un moniteur archivé, un moniteur dont la surveillance est désactivée et un moniteur couvert par un événement de maintenance en cours ne votent pas. Un moniteur qui dit seulement si un équipement réseau répond ne vote pas non plus là où cet équipement compte lui-même : [Ce qui vote](#ce-qui-vote) dit lesquels.
:::

:::details Un site n'a plus de statut
Plus rien sur le site ne rapporte de statut : ses équipements ont leur interrogation désactivée ou n'ont pas de sonde, les moniteurs du site ou ceux derrière ses équipements ont leur surveillance désactivée, sont archivés ou ont été supprimés, ou tout a été déplacé vers d'autres sites, donc le dernier statut du site a été effacé et son alerte résolue. Réactivez l'interrogation de ces équipements, assignez-leur une sonde, ou réactivez la surveillance de ces moniteurs ou désarchivez-les, et le statut du site se calcule de nouveau.
:::

:::details L'alerte d'un site ne s'est pas déclenchée
**Alerter en cas de mauvaise santé** se déclenche lors du passage d'un statut opérationnel à un autre, si bien qu'un site déjà en mauvaise santé quand vous l'avez activé alerte à son prochain changement, après s'être rétabli. Vérifiez aussi que ce qui s'y trouve vote : les équipements et les moniteurs archivés, les équipements qui attendent leur première interrogation, ceux que personne n'interroge et les moniteurs dont la surveillance est désactivée ne votent jamais, et rien de ce qui se trouve sur un site en maintenance ne vote dans les agrégations au-dessus de lui.
:::

## Étapes suivantes

:::cards
- [Surveillance des équipements réseau](/docs/monitor/network-device-monitor): Ajouter, interroger et alerter sur les équipements rattachés à ces sites.
- [Les équipements par site dans les graphiques](/docs/monitor/network-device-monitor#les-équipements-par-site-dans-les-graphiques): Comparer la latence, la perte de paquets ou le trafic des ports entre vos sites.
- [Trafic réseau](/docs/monitor/network-traffic): Voir le trafic d'un site grâce aux enregistrements de flux de ses équipements.
- [Inventaire](/docs/inventory/overview): Les équipements réseau aux côtés de tous vos autres actifs.
:::
