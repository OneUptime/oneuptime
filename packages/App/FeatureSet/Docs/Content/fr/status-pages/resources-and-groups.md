# Ressources et groupes de la page de statut

Une ressource est une ligne de votre page de statut : un moniteur ou un groupe de moniteurs, avec un nom que vos clients comprennent, son statut actuel et, si vous le souhaitez, sa disponibilité et son historique. Les groupes sont des sections qui contiennent des ressources, si bien qu'une page de quarante moniteurs se lit comme « API », « Application web » et « Pipeline de données » plutôt que comme une liste sans fin. Vous construisez les deux sur un seul écran : ouvrez une page de statut et choisissez **Ressources** dans son menu latéral.

> [!TIP]
> Vous débutez ? Suivez d'abord le guide : [Publier une page de statut](/docs/guides/status-page).

:::cards
- [Ajouter un moniteur](#ajouter-un-moniteur): Mettre un moniteur sur la page, avec le nom que lisent les visiteurs.
- [Groupes](#groupes): Diviser la page en sections, et les imbriquer.
- [Règles de moniteurs](#ajouter-des-moniteurs-automatiquement-avec-des-règles-de-moniteurs): Laisser une règle ajouter pour vous chaque moniteur correspondant.
- [Règles de groupes de moniteurs](#ajouter-des-groupes-de-moniteurs-automatiquement-avec-des-règles-de-groupes-de-moniteurs): Laisser une règle ajouter pour vous chaque groupe de moniteurs correspondant.
- [Importer des groupes depuis un CSV](#importer-des-groupes-depuis-un-csv): Construire une hiérarchie profonde en une fois.
:::

Les visiteurs jugent « est-ce chez moi ou chez eux ? » à partir de ces lignes ; nommez-les donc comme vos clients parlent de votre produit : **Checkout API**, pas `prod-checkout-lb-healthcheck-us-east-1`.

## Comment un statut remonte la page

Chaque ligne montre le statut actuel de son moniteur. Chaque niveau au-dessus montre le pire statut de tout ce qui se trouve en dessous, le pire statut étant celui qui a la priorité la plus élevée parmi les statuts de moniteur de votre projet.

```mermaid title="Comment le statut d'un moniteur atteint le haut de la page"
flowchart TB
    subgraph Rows["Lignes de ressources"]
        direction LR
        M["Moniteur :<br/>son propre statut"]
        MG["Groupe de moniteurs :<br/>le pire de ses moniteurs"]
    end
    Rows --> G["Titre de groupe :<br/>pire statut en dessous"]
    G --> P["Groupe parent :<br/>pire statut en dessous"]
    Rows --> O["Bannière de statut global :<br/>pire statut de la page"]
```

Une ressource décide de plus que la couleur de sa ligne :

- **Les moniteurs archivés ne sont pas affichés.** Un moniteur archivé n'est plus vérifié, son dernier statut est donc figé ; la page omet sa ligne (et l'écarte du statut d'un groupe de moniteurs) plutôt que d'afficher ce statut figé comme s'il était actuel. La ligne est conservée : désarchiver le moniteur la fait revenir immédiatement.
- **Un moniteur dont la surveillance est désactivée affiche Non surveillé.** Rien ne le vérifie, le dernier statut qu'il avait ne dit donc plus rien : sa ligne affiche **Non surveillé** en gris et ne compte ni pour le groupe au-dessus d'elle ni pour la bannière du statut global. Ses barres d'historique gardent son historique jusqu'à la désactivation de sa surveillance et écartent le temps qui suit : un jour où elle était désactivée indique **Non surveillé**, et non une absence de données, et un jour où elle l'était en partie dit pendant combien de temps. Un groupe de moniteurs ne compte que ses moniteurs dont la surveillance est activée, et affiche **Non surveillé** quand elle est désactivée pour tous ; ses barres et sa disponibilité écartent, pour chaque moniteur, le temps où sa surveillance est désactivée, et un jour où elle l'était pour tous indique aussi **Non surveillé**. Quand rien sur la page n'est surveillé, la bannière le dit. Les barres et la disponibilité excluent de la même façon le temps pendant lequel un incident déclaré à la main ou un événement de maintenance a mis un moniteur en pause sans le mettre dans un statut : son statut n'était que ce que sa dernière vérification avait vu, et un jour qu'une telle pause a exclu indique **Mis en pause par un incident** ou **Mis en pause pour une maintenance planifiée**, et non **Non surveillé**. Une pause par un incident ou un événement qui a mis le moniteur dans un statut compte comme ce statut. Voir [Surveillance pendant qu'un incident est ouvert](/docs/incidents/declaring-incidents#surveillance-pendant-quun-incident-est-ouvert) et [Ce qu'un événement affecte](/docs/scheduled-maintenance/index#ce-quun-événement-affecte).
- **Un moniteur que rien n'a encore vérifié affiche Pas encore surveillé.** Tout moniteur démarre dans un statut opérationnel : tant que sa première vérification n'est pas revenue, sa ligne affiche **Pas encore surveillé** en gris plutôt que ce statut, et ne compte ni pour le groupe au-dessus d'elle ni pour la bannière du statut global. Un groupe de moniteurs écarte de son statut ses moniteurs que rien n'a encore vérifiés, et affiche **Pas encore surveillé** quand aucun d'eux n'a été vérifié. Ses barres d'historique et sa disponibilité commencent aussi à la première vérification : un jour antérieur indique une absence de données, et non un jour en service, et une ressource que rien n'a encore vérifiée affiche un tiret comme disponibilité et est écartée de la disponibilité du groupe au-dessus d'elle et du pourcentage de disponibilité global. Un statut qu'un incident ou une personne a fixé avant la première vérification est affiché, et compté dans la disponibilité, tel quel. Quand rien sur la page n'a encore été vérifié, la bannière le dit.
- **Les ressources décident des incidents que la page affiche.** Un incident apparaît ici, et les abonnés de la page en sont informés, quand l'un des moniteurs de l'incident est une ressource de la page, directement ou via un groupe de moniteurs. Mettez le même moniteur sur plusieurs pages et ses incidents les atteignent toutes, sauf si un incident est limité à certaines de ces pages. Voir [Une page de statut par public](/docs/status-pages/one-status-page-per-audience).
- **La ligne d'un groupe de moniteurs représente chaque moniteur qu'il contient, y compris pour les abonnés.** Sur une page qui laisse les abonnés choisir des ressources, quelqu'un qui s'abonne à un groupe de moniteurs est informé des incidents, des événements de maintenance et des annonces de n'importe quel moniteur du groupe, comme s'il avait choisi ce moniteur. Voir [Abonnés et annonces](/docs/status-pages/subscribers#laisser-les-abonnés-choisir-ressources-et-types-dévénements).

## L'écran Ressources

L'entrée s'appelle **Ressources** dans les projets où les groupes de moniteurs sont activés, et **Moniteurs** dans les autres ; c'est le même écran. Les groupes avaient autrefois leur propre page, et l'ancienne adresse `/groups` ouvre désormais cet écran.

L'écran est divisé en deux :

| Partie | Ce qu'elle contient |
| ---- | ------------- |
| **Navigateur de groupes** (à gauche) | Chaque groupe de la page, en arbre, avec un champ **Rechercher des groupes...** au-dessus et un décompte en dessous, comme `3 groups · 12 resources`. Une longue liste se termine par un bouton **Show N more of M**. |
| **Haut de la page** | La première ligne du navigateur : les ressources sans groupe, que les visiteurs voient en premier, au-dessus de chaque groupe. Sur une page sans groupe, le volet de droite s'intitule plutôt **Toutes les ressources**. |
| **Volet des ressources** (à droite) | Les ressources du groupe sélectionné. Son en-tête contient **Modifier le groupe**, le bouton principal **Ajouter un moniteur** et un menu **Plus d'actions**. |
| En-tête de la carte | **Nouveau groupe**, et un menu à trois points avec **Importer des groupes depuis un CSV** et **Actualiser**. |

**Les états vides disent quoi faire.** Un groupe vide affiche **Aucun moniteur ici pour le moment** avec **Ajouter un moniteur**, **Ajouter plusieurs** et, seulement tant que la page n'a encore aucun groupe, **Créer un groupe**. Une recherche sans résultat affiche **Aucune ressource ne correspond à votre recherche**.

## Ajouter un moniteur

:::steps
### Choisir où va la ligne

Dans le navigateur de groupes, sélectionnez le groupe auquel appartient la ressource, ou **Haut de la page** pour une ligne sans groupe.

### Cliquer sur Ajouter un moniteur

La boîte de dialogue **Add a monitor to {group}** s'ouvre. Elle tient sur une seule page.

### Choisir le moniteur

Choisissez-le dans **Moniteur** (texte indicatif **Sélectionner le moniteur**). **Nom d'affichage**, le texte que lisent les visiteurs, se remplit avec le nom du moniteur et le suit si vous choisissez un autre moniteur, jusqu'à ce que vous saisissiez un nom à vous. Il est stocké à part du nom du moniteur : le renommer ici ne change rien à la surveillance.

### Régler les options d'affichage, si vous le souhaitez

**Plus de champs** est replié. Il contient **Description** (du Markdown facultatif affiché sous la ligne, idéal pour une phrase expliquant ce que fait vraiment le service ; une image qui s'y trouve est montrée à chaque visiteur) et les [options d'affichage](#options-daffichage-dune-ressource). Laissez-le fermé et la ressource reçoit leurs valeurs par défaut.

### Enregistrer la ressource

Cliquez sur **Ajouter un moniteur**. La ligne apparaît dans le groupe, et sur la page de statut.
:::

Dans un groupe en grille, la boîte de dialogue demande aussi la ligne et la colonne où va le moniteur, au-dessus de **Plus de champs** ; voir [Disposition en liste ou en grille](#disposition-en-liste-ou-en-grille).

> [!TIP]
> Pour afficher plusieurs vérifications sur une seule ligne, ajoutez un [groupe de moniteurs](/docs/monitor/monitor-groups). Avec le commutateur **Groupes de moniteurs** activé (**Paramètres du projet** > **Basique** > **Produits**, qui s'enregistre dès que vous le basculez), un lien sous la liste déroulante indique **Ajoutez plutôt un groupe de moniteurs.** Cliquez dessus et **Moniteur** devient **Groupe de moniteurs** (**Sélectionner le groupe de moniteurs**) ; **Ajoutez plutôt un moniteur.** revient en arrière.

**Modifier la ressource**, le crayon d'une ligne, s'ouvre sur ce que montre la ligne : la ligne d'un groupe de moniteurs sur **Groupe de moniteurs**, avec le groupe choisi, et celle d'un moniteur sur **Moniteur**. Avec le commutateur **Groupes de moniteurs** activé, le lien sous la liste déroulante indique **Affichez plutôt un moniteur.** sur la ligne d'un groupe et **Affichez plutôt un groupe de moniteurs.** sur celle d'un moniteur. Il échange la liste déroulante dans cette boîte de dialogue seulement, et l'enregistrement fait montrer à la ligne ce que vous avez choisi à la place. **Nom d'affichage** suit le nouveau choix tant qu'il est encore le nom de ce que la ligne montrait, et reste tel quel si vous avez renommé la ligne. Dans la liste, la ligne d'un groupe dont le nom d'affichage est celui du groupe indique **Identique au nom du groupe de moniteurs**.

### En ajouter plusieurs à la fois

**Ajouter plusieurs** (aussi **Ajouter plusieurs moniteurs** dans le menu **Plus d'actions**) ouvre **Ajouter plusieurs moniteurs**. Elle tient elle aussi sur une seule page : une sélection multiple **Moniteurs**, puis les mêmes **Plus de champs** repliés, dont les options d'affichage s'appliquent à chaque moniteur choisi. Chaque ressource prend son nom d'affichage et sa description de son moniteur, et **Ajouter des moniteurs** les ajoute tous. C'est le moyen le plus rapide d'alimenter une nouvelle page.

La sélection multiple a un onglet **Étiquettes** : cliquez sur une étiquette et chaque moniteur qui la porte est sélectionné d'un coup.

Les groupes de moniteurs s'ajoutent de la même façon. Avec l'interrupteur **Groupes de moniteurs** activé, **Plus d'actions** propose aussi **Ajouter plusieurs groupes de moniteurs**, qui ouvre **Ajouter plusieurs groupes de moniteurs** : une sélection multiple **Groupes de moniteurs**, puis les mêmes **Plus de champs** repliés. Chaque ressource prend son nom d'affichage et sa description de son groupe de moniteurs, et **Ajouter des groupes de moniteurs** les ajoute tous ; un groupe de moniteurs déjà sur la page reste tel quel et est listé sous **Déjà ajoutés**. Le lien sous la sélection multiple, **Ajoutez plutôt des groupes de moniteurs.** ou **Ajoutez plutôt des moniteurs.**, passe d'une boîte de dialogue à l'autre en gardant les options d'affichage choisies. Dans un groupe vide, **Ajouter plusieurs** s'ouvre sur les groupes de moniteurs quand **Ajouter un moniteur** a été basculé vers eux.

### Ajouter deux fois par étiquette est sans risque

Une page de statut ne liste un moniteur qu'une fois. L'ajout est idempotent : choisir de nouveau la même étiquette après avoir étiqueté quelques nouveaux moniteurs n'ajoute que les nouveaux – les moniteurs déjà sur la page restent exactement tels quels, avec le nom d'affichage et les options que vous leur avez donnés.

Le résumé à la fin de l'ajout groupé le dit : les moniteurs ajoutés sont listés sous **Ajouté**, et ceux qui étaient déjà là sous **Déjà ajoutés**. Rien n'est signalé comme un échec, et rien n'est écrit pour eux.

La même règle vaut partout où une ressource est créée. Ajouter un moniteur déjà présent sur la page depuis le formulaire d'ajout unique, ou faire pointer une ressource existante vers lui depuis le formulaire de modification, est refusé avec *« This monitor is already added to this status page »* – y compris quand la ressource existante se trouve dans un autre groupe, car un visiteur verrait quand même le moniteur deux fois. Pour afficher un moniteur dans un autre groupe, supprimez la ressource qu'il a déjà et ajoutez-le là où vous le voulez.

Une ressource montre un moniteur ou un groupe de moniteurs, jamais les deux et jamais aucun des deux. Diriger une ressource vers l'un vide l'autre : passer une ligne d'un moniteur à un groupe de moniteurs se fait en une seule modification. Par l'API, une ressource qui nomme les deux est refusée avec *« A status page resource shows a monitor or a monitor group, not both. Send one of them. »*, et une ressource qui n'en nomme aucun, ou une modification qui ne lui en laisserait aucun, avec *« A status page resource needs a monitor or a monitor group to show »*.

## Options d'affichage d'une ressource

La section **Plus de champs** est la même dans le formulaire d'ajout unique et dans la boîte de dialogue groupée. Elle commence repliée dans les deux, ainsi que dans **Modifier la ressource**, où son en-tête replié montre ce qui n'y est pas à sa valeur par défaut. Tout ici se règle par ressource : deux lignes du même groupe peuvent être configurées différemment.

| Champ | Par défaut | Ce qu'il fait |
| ----- | ------- | ------------ |
| **Infobulle** (`displayTooltip`) | Vide | Affichée comme infobulle à côté de la ressource sur votre page de statut. Servez-vous-en pour la portée : « clients aux États-Unis et dans l'UE ». |
| **Afficher l'état actuel de la ressource** (`showCurrentStatus`) | Activé | Affiche le statut actuel, comme opérationnel, dégradé ou hors ligne, à côté de la ligne. |
| **Afficher le % de disponibilité** (`showUptimePercent`) | Désactivé | Affiche un pourcentage de disponibilité à côté de la ressource. |
| **Sélectionner la précision de disponibilité** (`uptimePercentPrecision`) | Une décimale | Apparaît dès que **Afficher le % de disponibilité** est activé, et devient alors obligatoire. |
| **Afficher le graphique de l'historique des états** (`showStatusHistoryChart`) | Activé | Affiche les barres d'historique de disponibilité jour par jour de la ressource. |

**Nom d'affichage** (`displayName`) et **Description** (`displayDescription`) ne servent eux aussi qu'à l'affichage : ils ne modifient jamais le moniteur lui-même.

## Pourcentages de disponibilité et graphiques d'historique

**Afficher le % de disponibilité** et **Afficher le graphique de l'historique des états** lisent tous deux un réglage valable pour toute la page : le nombre de jours qu'ils couvrent. C'est **Historique de disponibilité** dans la carte **Ce que montre votre page de statut** de **Pages de statut → votre page → Avancé → Paramètres**. Il accepte de 1 à 90 jours et vaut 90 par défaut. Activez donc les commutateurs ressource par ressource, puis fixez la fenêtre une fois pour toute la page.

**La précision est une question de jugement.** **Sélectionner la précision de disponibilité** propose `99% (No Decimal)`, `99.9% (One Decimal)`, `99.99% (Two Decimal)` et `99.999% (Three Decimal)`. Plus de décimales ont l'air précises et invitent à discuter de la troisième ; si vous publiez un SLA à trois neuf, alignez-vous dessus, sans plus.

Les groupes ont leurs propres copies de ces commutateurs (voir plus bas) : un groupe peut ainsi afficher un pourcentage consolidé pendant que les moniteurs qu'il contient restent discrets, ou l'inverse.

Les couleurs des barres du graphique d'historique se règlent sous **Plus de paramètres** sur la page **Apparence**, et les statuts de moniteur qui comptent comme « en panne » dans **Compte comme indisponibilité**, dans la carte **Ce que montre votre page de statut** des **Paramètres** – les deux sont décrits dans [Personnalisation et domaines de la page de statut](/docs/status-pages/branding-and-domains).

Chaque barre correspond à un jour. Survolez une barre ou cliquez dessus (touchez-la sur un téléphone, ou appuyez sur Entrée au clavier) pour lire la journée : sa disponibilité, la durée de chaque statut, les incidents déclarés ce jour-là et la maintenance planifiée qui s'y est déroulée, chacun avec un lien vers sa propre page. Sur une page qui montre les épisodes mais pas les incidents, la journée liste à la place l'épisode auquel appartient chacun de ses incidents, une seule fois, avec un lien vers la page de l'épisode. Un jour de maintenance planifiée porte une bande bleue en haut de sa barre, et tant qu'un événement est en cours, chaque ressource de ses moniteurs affiche « En maintenance » à côté de son nom. La maintenance ne change ni la couleur d'une barre ni la disponibilité, qui viennent des statuts du moniteur. Un événement avec un **Changer le statut du moniteur en** compte son temps comme ce statut : pour compter les travaux planifiés comme disponibles, donnez-lui un statut qui ne fait pas partie de ceux de **Compte comme indisponibilité** sur la page. Un événement sans statut exclut son temps des barres et de la disponibilité, comme le temps avec la surveillance désactivée en est exclu : rien n'a vérifié le moniteur, donc le statut dans lequel il a été laissé ne dit rien des travaux. Un jour entièrement couvert par ce temps indique **Mis en pause pour une maintenance planifiée**, et non **Non surveillé**. Voir [Ce qu'un événement affecte](/docs/scheduled-maintenance/index#ce-quun-événement-affecte).

Chaque barre est une journée dans le fuseau horaire du lecteur, celui dans lequel la page affiche toutes les autres heures, si bien que la dernière barre est son aujourd'hui. La barre d'un groupe de moniteurs montre combien de temps le groupe lui-même est resté dans chaque statut ce jour-là : à chaque instant, le groupe a le pire statut parmi ses moniteurs, si bien que les statuts d'une journée totalisent le temps pendant lequel au moins un de ses moniteurs était vérifié, et jamais plus que la journée.

**Heures de service.** La disponibilité est mesurée 24 h/24, sauf si vous donnez à la page des heures de service, par exemple du lundi au samedi de 08:00 à 20:00, dans **Plus de paramètres** → **Heures de service** sur la même page **Paramètres**. Chaque pourcentage et chaque barre portent alors uniquement sur ces heures, et une ligne au-dessus des ressources dit aux visiteurs lesquelles. Chaque barre est une journée dans le fuseau horaire des heures de service, la même pour chaque visiteur. Un jour qui n'en a aucune, comme un dimanche fermé ou un jour férié, a une barre grise qui indique **En dehors des heures de service** : ni disponible ni en panne, et ses incidents restent listés. Les vérifications, les incidents, les alertes et les notifications aux abonnés continuent 24 h/24. Les SLO ont leurs propres [heures de service](/docs/slo/introduction#heures-de-service).

## Groupes

La plupart des groupes n'ont besoin que d'un nom.

:::steps
### Cliquer sur Nouveau groupe

**Créer un nouveau groupe de page de statut** s'ouvre : deux champs, puis deux sections repliées.

### Nommer le groupe

Saisissez le **Nom du groupe** : le titre de section que voient les visiteurs.

### L'imbriquer, s'il appartient à un autre groupe

Choisissez un **Groupe parent**, ou laissez **Aucun groupe parent (premier niveau)**. **Ajouter un sous-groupe** dans les menus d'un groupe le remplit pour vous.

### Créer le groupe

Cliquez sur **Créer un groupe de page de statut**. Le groupe apparaît dans le navigateur, prêt à recevoir des moniteurs.
:::

Les deux champs sont **Nom du groupe** (`name`) et **Groupe parent** (`parentStatusPageGroupId`). Les deux sections repliées contiennent tout le reste :

- **Mise en page** – son en-tête replié indique **Liste** ou **Grille**. Elle contient **Mode d'affichage** et les axes d'une grille (voir [Disposition en liste ou en grille](#disposition-en-liste-ou-en-grille)), et s'ouvre d'elle-même pour un groupe en grille.
- **Plus de champs** – les copies, au niveau du groupe, des options de ressource :
  - **Description du groupe** (`description`) – Markdown facultatif, affiché sous le titre. Une image qui s'y trouve est montrée à chaque visiteur.
  - **Développer par défaut sur la page de statut** (`isExpandedByDefault`) – activé par défaut : si la section commence ouverte ou repliée pour les visiteurs.
  - **Afficher l'état actuel du groupe** (`showCurrentStatus`) – activé par défaut. Affiche un statut à côté du titre du groupe.
  - **Agrégation du statut** (`statusAggregation`) – **Pire statut** par défaut : comment le groupe agrège les statuts de ses ressources (**Pire statut**, **Panne partielle**, **Seuil hors ligne** ou **Meilleur statut**), avec **Seuil hors ligne (%)** (`offlineThresholdPercent`) dès que **Seuil hors ligne** est choisi.
  - **Afficher le % de disponibilité** (`showUptimePercent`) – désactivé par défaut, avec **Sélectionner la précision de disponibilité** dès qu'il est activé.

Pour modifier un groupe, utilisez **Modifier le groupe** dans l'en-tête du volet, ou **Modifier le groupe** dans le menu de ligne du navigateur : **Modifier le groupe de la page de statut** s'ouvre, avec un bouton **Enregistrer les modifications**. L'en-tête du volet affiche des pastilles pour les réglages activés – **Grille**, **Réduit par défaut**, **Disponibilité %** –, pour que vous voyiez comment un groupe est configuré sans ouvrir le formulaire.

### Gérer un groupe

| Où | Actions |
| ----- | ------- |
| Le menu de ligne du navigateur | **Modifier le groupe**, **Monter**, **Descendre**, **Afficher l'ID**, **Supprimer le groupe** |
| Le menu **Plus d'actions** du volet | **Modifier ce groupe**, **Ajouter un sous-groupe**, **Monter le groupe**, **Descendre le groupe**, **Afficher l'ID du groupe**, **Actualiser**, **Supprimer ce groupe** |

Un groupe enregistré sans nom s'affiche comme **Groupe sans titre**, bon signe que vous vouliez saisir quelque chose.

## Imbriquer des groupes

Les groupes s'imbriquent : définissez **Groupe parent** sur l'enfant, ou utilisez **Ajouter un sous-groupe dans ce groupe** dans le navigateur. Le texte d'aide du formulaire décrit la forme pour laquelle il est conçu – quelque chose comme Unités › Région › Marché –, et chaque niveau montre le statut et la disponibilité consolidés de tout ce qui se trouve en dessous.

Quand un groupe a des enfants, le volet des ressources affiche une rangée de pastilles **Sous-groupes** qui mène directement à chacun, pour que vous parcouriez la hiérarchie sans revenir au navigateur.

L'imbrication est rentable sur les grandes pages : un hébergeur avec des régions au sein de produits, ou un distributeur avec des marchés au sein d'unités commerciales. Sur une page de douze moniteurs, un seul niveau plat est plus accueillant.

## Disposition en liste ou en grille

La section **Mise en page** du formulaire de groupe définit le **Mode d'affichage** (`viewMode`) du groupe, qui change la façon dont le groupe apparaît sur la page de statut.

| Si vous voulez… | Choisissez |
| --------------- | ---- |
| Afficher une simple liste verticale de services, un par ligne | **Liste** (la valeur par défaut) |
| Afficher le même service sur plusieurs régions ou locataires sous forme de matrice | **Grille** |

Choisissez **Grille** et quatre champs de plus apparaissent :

| Champ | Ce qu'il faut saisir |
| ----- | ------------- |
| **Libellé de l'axe des lignes** | Le nom de la dimension des lignes, texte indicatif `Service`. |
| **Valeurs de l'axe des lignes** | Les lignes, ajoutées une à une avec **Add Row** (texte indicatif `e.g. Auth`). |
| **Étiquette de l'axe des colonnes** | La dimension des colonnes, texte indicatif `Region`. |
| **Valeurs de l'axe des colonnes** | Les colonnes, ajoutées avec **Add Column** (texte indicatif `e.g. US-East`). |

Chaque moniteur d'un groupe en grille occupe une cellule : **Ajouter un moniteur** et la boîte de dialogue groupée demandent donc la ligne et la colonne en plus du moniteur, avec vos propres libellés d'axes.

> [!IMPORTANT]
> Définissez les axes avant d'ajouter des moniteurs. Un groupe en grille sans lignes ni colonnes affiche un avis indiquant qu'il n'y a encore nulle part où placer un moniteur, avec un bouton **Configurer la grille** qui ouvre le formulaire du groupe sur sa section **Mise en page**, et son bouton **Ajouter un moniteur** est retiré jusqu'à ce que ce soit fait.

## Ordonner ce que voient les visiteurs

L'ordre, c'est vous qui le fixez, pas l'alphabet :

| Quoi | Comment le réordonner |
| ---- | ------------------ |
| Les ressources d'un groupe | Faites glisser une ligne. Le volet le dit : **Faites glisser une ligne pour changer l'ordre vu par les visiteurs**. |
| Les groupes entre eux | **Monter** / **Descendre** dans le menu de ligne du navigateur, ou **Monter le groupe** / **Descendre le groupe** dans **Plus d'actions**. |
| Les ressources sans groupe | Elles sont dans **Haut de la page** et s'affichent toujours au-dessus de chaque groupe : mettez-y donc la chose que tout le monde vérifie en premier. |

**Deux cas où le glisser-déposer est désactivé.** Une recherche dans le champ **Search in {group}...** désactive le réordonnancement – le volet indique `N of M shown · drag to reorder is off while filtering` –, videz donc d'abord la recherche. Et les groupes en grille ne se réordonnent jamais par glisser-déposer, car la place d'un moniteur vient de sa ligne et de sa colonne.

Placez en haut le service sur lequel on vous interroge le plus. Les visiteurs qui arrivent sur la page pendant une panne s'arrêtent généralement de lire après le premier écran.

## Ajouter des moniteurs automatiquement avec des règles de moniteurs

Une règle de moniteurs ajoute des moniteurs à la page pour vous : décrivez les moniteurs une fois, et chaque moniteur correspondant atterrit dans le groupe que vous avez choisi. Vous les trouverez sous **Règles → Règles de moniteurs**, juste sous Ressources dans le menu latéral de la page.

:::steps
### Ouvrir Règles de moniteurs

Ouvrez la page de statut, choisissez **Règles de moniteurs** dans la section **Règles** de son menu latéral (cliquez sur le titre de la section si elle est repliée), et cliquez sur **Créer une règle de moniteurs**.

### Indiquer à quels moniteurs elle s'applique

Sous **Correspondance**, ajoutez au moins une condition sur **Étiquettes du moniteur** (un moniteur portant l'une d'elles correspond), **Nom du moniteur** ou **Description du moniteur**. Avec deux conditions ou plus, choisissez si un moniteur doit les remplir toutes ou une seule. Les deux motifs acceptent une expression régulière insensible à la casse (`^api-.*`) ou un joker `*` (`*checkout*`) ; `.*` correspond à tous les moniteurs.

### Choisir le groupe

Sous **Groupe**, choisissez **Ajouter les moniteurs à**, ou laissez vide pour ajouter les moniteurs en haut de la page. Le **Nom** de la règle en est tiré, par exemple « Ajouter des moniteurs à Site web », jusqu'à ce que vous saisissiez votre propre nom. **Plus de champs** contient les mêmes options d'affichage qu'une ressource, et la **Description** de la règle ; sur une règle, **Afficher le % de disponibilité** commence activé.

### Enregistrer la règle

La règle s'exécute immédiatement sur chaque moniteur existant, et la liste montre le groupe auquel elle ajoute des moniteurs sous **Ajoute des moniteurs à**. Une nouvelle règle est active : son interrupteur **Activé** se trouve dans son formulaire de modification.
:::

Ensuite, une règle s'exécute de nouveau pour un moniteur chaque fois qu'un moniteur est créé ou que ses étiquettes, son nom ou sa description changent. Une règle ne retire que les ressources qu'elle a ajoutées : la désactiver ou la supprimer les retire de la page, et un moniteur que vous avez ajouté à la main n'est jamais touché. Un moniteur déjà sur la page n'est jamais ajouté deux fois.

## Ajouter des groupes de moniteurs automatiquement avec des règles de groupes de moniteurs

Lorsque les groupes de moniteurs sont activés dans votre projet, une règle de groupes de moniteurs fait pour les groupes de moniteurs ce qu'une règle de moniteurs fait pour les moniteurs : chaque groupe de moniteurs correspondant est ajouté, sur une seule ligne, au groupe que vous avez choisi. Vous les trouverez sous **Règles → Règles de groupes de moniteurs**, sous Règles de moniteurs dans le menu latéral de la page.

:::steps
### Ouvrir Règles de groupes de moniteurs

Ouvrez la page de statut, choisissez **Règles de groupes de moniteurs** dans la section **Règles** de son menu latéral, et cliquez sur **Créer une règle de groupes de moniteurs**.

### Indiquer à quels groupes de moniteurs elle s'applique

Sous **Correspondance**, ajoutez au moins une condition sur **Étiquettes du groupe de moniteurs** (un groupe de moniteurs portant l'une d'elles correspond) ou **Nom du groupe de moniteurs**. Le nom accepte une expression régulière insensible à la casse (`^team-.*`) ou un joker `*` (`*checkout*`) ; `.*` correspond à tous les groupes de moniteurs.

### Choisir où vont les groupes de moniteurs

Sous **Groupe**, choisissez **Ajouter les groupes de moniteurs à**, ou laissez vide pour ajouter les groupes de moniteurs en haut de la page. Le **Nom** de la règle en est tiré, par exemple « Ajouter des groupes de moniteurs à Site web ». **Plus de champs** contient les mêmes options d'affichage qu'une règle de moniteurs.

### Enregistrer la règle de groupes de moniteurs

La règle s'exécute immédiatement sur chaque groupe de moniteurs existant. Chaque ligne qu'elle ajoute porte le nom de son groupe de moniteurs.
:::

Ensuite, une règle s'exécute de nouveau pour un groupe de moniteurs chaque fois qu'un groupe de moniteurs est créé ou que ses étiquettes ou son nom changent. Comme pour les règles de moniteurs, une règle ne retire que les lignes qu'elle a ajoutées, et un groupe de moniteurs déjà sur la page n'est jamais ajouté deux fois. Dans Terraform, la règle est la ressource `oneuptime_status_page_monitor_group_rule`, et une ligne qu'elle a ajoutée la désigne dans `status_page_monitor_group_rule_id`.

## Importer des groupes depuis un CSV

Construire une hiérarchie profonde à la main est fastidieux. **Importer des groupes depuis un CSV**, dans le menu à trois points de l'en-tête de la carte, ouvre la boîte de dialogue **Importer des groupes depuis un CSV**.

:::steps
### Télécharger le modèle

Cliquez sur **Télécharger le modèle CSV** pour obtenir `status-page-groups-template.csv`.

### Le remplir

Une ligne par groupe. Seul `name` est obligatoire ; les colonnes sont listées ci-dessous.

### Téléverser et prévisualiser

Cliquez sur **Choisir un fichier CSV**, choisissez votre fichier, puis **Aperçu de l'import** pour vérifier ce qui sera créé avant que quoi que ce soit ne soit écrit.

### Importer

Lancez l'import. Un tableau **Résultats de l'import** liste chaque ligne comme **Créé**, **Échec** ou **Ignoré**, avec la raison, si bien qu'une ligne erronée ne disparaît jamais en silence.
:::

| Colonne | Ce qu'elle définit |
| ------ | ------------ |
| `name` | Le nom du groupe. Obligatoire. |
| `parentName` | Le nom du groupe dans lequel celui-ci s'imbrique. |
| `description` | La description du groupe. |
| `isExpandedByDefault` | Si la section commence ouverte pour les visiteurs. |
| `showCurrentStatus` | Si un statut s'affiche à côté du titre du groupe. |
| `showUptimePercent` | Si un pourcentage de disponibilité s'affiche à côté du groupe. |
| `uptimePercentPrecision` | Le nombre de décimales de ce pourcentage. |
| `viewMode` | `List` ou `Grid`. |
| `rowAxisLabel` | Le nom de la dimension des lignes, pour un groupe en grille. |
| `rowAxisValues` | Les valeurs des lignes, pour un groupe en grille. |
| `columnAxisLabel` | Le nom de la dimension des colonnes, pour un groupe en grille. |
| `columnAxisValues` | Les valeurs des colonnes, pour un groupe en grille. |
| `statusAggregation` | `Worst Status`, `Partial Outage`, `Threshold` ou `Best Status`. |
| `offlineThresholdPercent` | Pourcentage hors ligne (de 1 à 100), lorsque `statusAggregation` vaut `Threshold`. |

L'import crée des groupes, pas des ressources : ajoutez ensuite des moniteurs avec **Ajouter un moniteur**, **Ajouter plusieurs** ou une règle de moniteurs.

## Dépannage

:::details « This monitor is already added to this status page »
Une page liste chaque moniteur une seule fois, même d'un groupe à l'autre. Le moniteur a déjà une ressource, peut-être dans un autre groupe ou ajoutée par une règle de moniteurs. Cherchez-le dans le navigateur, supprimez cette ressource et ajoutez le moniteur là où vous le voulez.
:::

:::details « A status page resource needs a monitor or a monitor group to show »
L'API, Terraform ou un script a envoyé une ressource sans moniteur ni groupe de moniteurs, ou une modification qui vide ce qu'elle montre. Envoyez `monitorId` ou `monitorGroupId`, l'un des deux. Pour diriger une ressource vers l'autre type, envoyez le nouveau dans la même modification : l'ancien est vidé. Les ressources qui ne montraient ni l'un ni l'autre avant cette règle n'ont jamais été montrées aux visiteurs, et une mise à niveau les supprime.
:::

:::details Un moniteur que j'ai ajouté n'apparaît pas sur la page de statut
Vérifiez si le moniteur est archivé : la ligne d'un moniteur archivé est omise jusqu'à ce que vous le désarchiviez. Vérifiez aussi le groupe : un groupe configuré pour commencer replié (**Développer par défaut sur la page de statut** désactivé) cache ses lignes jusqu'à ce qu'un visiteur l'ouvre.
:::

:::details Il n'y a pas de bouton Ajouter un moniteur dans un groupe en grille
La grille n'a encore ni lignes ni colonnes. Cliquez sur **Configurer la grille**, ajoutez les valeurs des axes dans la section **Mise en page**, et **Ajouter un moniteur** revient.
:::

:::details Je ne peux pas faire glisser les lignes
Videz le champ **Search in {group}...** : le réordonnancement est désactivé tant que le volet est filtré. Les groupes en grille ne se réordonnent jamais par glisser-déposer.
:::

## Étapes suivantes

:::cards
- [Personnalisation et domaines de la page de statut](/docs/status-pages/branding-and-domains): Logo, favicon, couleurs du graphique d'historique et votre propre domaine.
- [Abonnés et annonces](/docs/status-pages/subscribers): Qui est prévenu quand ces ressources changent.
- [Une page de statut par public](/docs/status-pages/one-status-page-per-audience): Le même moniteur sur plusieurs pages, et un incident qui n'en atteint que certaines.
- [API publique](/docs/status-pages/public-api): Lire les ressources, les groupes et la disponibilité en JSON.
:::
