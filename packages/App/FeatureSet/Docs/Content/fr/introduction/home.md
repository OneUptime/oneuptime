# Page d'accueil et raccourcis

L'accueil est la première page que vous voyez dans un projet. Il vous dit d'un coup d'œil si quelque chose demande votre attention en ce moment, et guide un nouveau projet dans sa première configuration. Cette page explique ce que montre l'accueil, comment trouver n'importe quel produit, page ou action dans le tableau de bord, et les raccourcis clavier qui vous évitent des allers-retours dans les menus.

:::cards
- [Ce que montre l'accueil](#ce-que-montre-laccueil): Si quelque chose ne va pas, ce qui demande votre attention, ce que contient le projet et tous les produits.
- [Se repérer](#se-repérer): Le menu Produits et les barres en haut de chaque page.
- [Rechercher](#rechercher-une-page-un-paramètre-ou-une-action): Trouver n'importe quelle page, paramètre ou action en tapant son nom.
- [Raccourcis clavier](#raccourcis-clavier): Aller à l'accueil, aux moniteurs ou aux incidents en deux touches.
:::

## Ce que montre l'accueil

Ouvrez **Accueil** dans la barre du haut, ou appuyez sur `g` puis `h` depuis n'importe où. L'accueil est la vue d'ensemble de votre projet, une seule page sans menu latéral. De haut en bas, il affiche :

1. Un champ de recherche, avec **Déclarer un incident** et **Créer** à côté.
2. Un bandeau qui dit si quelque chose ne va pas, avec cinq nombres qui comptent ce qui demande de l'attention.
3. **Bienvenue sur OneUptime 👋**, une liste de vérification pour un nouveau projet, jusqu'à ce qu'elle soit terminée, puis **À configurer ensuite** tant qu'il reste quelque chose.
4. **Attention requise**, chaque problème ouvert en ce moment, par son nom.
5. **Votre projet**, ce qui compose le projet, et **Maintenance à venir** quand une maintenance est planifiée.
6. **Explorer OneUptime**, tous les produits, une catégorie à la fois.

Tant que la liste **Bienvenue sur OneUptime 👋** d'un nouveau projet s'affiche, elle occupe tout l'accueil : la première chose que vous voyez est ce qu'il faut faire en premier. Un incident ouvert, ou tout ce qui demande quelqu'un, s'affiche quand même au-dessus. Masquez la liste, ou terminez-la, et le reste de l'accueil revient.

### Rechercher et créer

Le champ de recherche ouvre la recherche, comme `Mod` + `K` : tapez le nom de n'importe quelle page, d'un moniteur, d'un incident, d'une alerte, d'une page de statut ou d'une politique d'astreinte. Consultez la section [Rechercher](#rechercher-une-page-un-paramètre-ou-une-action). **Déclarer un incident** ouvre le formulaire de déclaration d'un incident. **Créer** propose **Créer un moniteur**, **Planifier une maintenance** et **Créer une annonce**. Chacun n'est affiché qu'aux personnes autorisées à l'utiliser.

### Le titre

Le bandeau du haut dit en mots où en est le projet. Ce qui est ouvert de plus urgent décide, et donne au bandeau sa couleur :

| Quand | L'accueil affiche |
| --- | --- |
| Un incident est ouvert | **Vos utilisateurs sont touchés**, en rouge |
| Aucun incident n'est ouvert, mais il y a des alertes ouvertes, des moniteurs non opérationnels ou des SLO à risque | **Quelque chose nécessite votre attention**, en orange |
| Aucun problème, et une maintenance est en cours | **Une maintenance est en cours** |
| Des moniteurs fonctionnent et rien n'est ouvert | **Tous les systèmes sont opérationnels** |
| Le projet n'a pas encore de moniteur | **Rien n'est encore surveillé** |

À côté, l'accueil indique quand il a chargé le projet pour la dernière fois, et **Actualiser** le recharge. L'accueil suit aussi ce qu'il compte au fil des changements : quand un incident, une alerte, un moniteur, un événement de maintenance ou un SLO est créé, modifié ou supprimé, la ligne, les nombres, **Attention requise** et **Maintenance à venir** se mettent à jour sans actualiser : en quelques secondes après un changement, et avec au plus une demi-minute de retard tant que les changements continuent d'arriver. Le nombre de moniteurs et de SLO du projet se met à jour en cinq minutes au plus, et aussitôt pour le premier. Quand vous revenez sur un onglet de l'accueil après une minute ou plus, il s'actualise tout seul.

Tant que rien n'est encore surveillé, la ligne se termine par le bouton **Créez votre premier moniteur**, qui ouvre la configuration guidée **Savoir quand mon site web ou mon API est en panne**, sauf si la liste de vérification en dessous propose déjà cette étape. Seules les personnes autorisées à créer des moniteurs le voient.

### Les cinq nombres

À côté du titre, chaque nombre compte quelque chose et ouvre la liste qui se cache derrière lui, dans le produit auquel elle appartient. Un nombre supérieur à zéro est en couleur, un zéro est gris.

| Nombre | Ce qu'il compte | Ouvre |
| --- | --- | --- |
| **Incidents actifs** | Les incidents qui ne sont pas résolus | **Incidents → Incidents actifs** |
| **Alertes actives** | Les alertes qui ne sont pas résolues | **Alertes → Alertes actives** |
| **Moniteurs non opérationnels** | Les moniteurs dont l'état n'est pas un état opérationnel. Les moniteurs archivés, et ceux dont la surveillance est désactivée, ne comptent pas. | **Moniteurs → Non opérationnel** |
| **Maintenance en cours** | Les événements de maintenance en cours | **Maintenance planifiée → Événements de maintenance en cours** |
| **SLO à risque** | Les SLO activés qui sont à risque ou ont épuisé leur budget d'erreur | **SLO** |

Tant qu'un SLO est à risque, **SLO à risque** ouvre la liste **SLO** filtrée sur ces SLO. Un projet sans moniteur voit **Aucun moniteur pour l'instant**, et un projet sans SLO voit **Aucun SLO pour l'instant** : un projet vide n'est pas un projet en bonne santé. Ces deux-là ouvrent alors les listes **Moniteurs** et **SLO**, où vous en créez un.

### Filtrer l'accueil par propriétaire

Quand plusieurs équipes partagent un projet, la puce **Propriétaire** au-dessus du titre restreint l'accueil au travail des personnes et des équipes que vous choisissez. C'est la même puce que sur les listes d'incidents, d'alertes, de moniteurs, de maintenances planifiées et de SLO, et elle fonctionne de la même façon : ce que l'un d'eux possède, ce qu'aucun d'eux ne possède, ce que personne ne possède, ou ce que quelqu'un possède. La propriété est directe : les éléments d'une équipe sont ceux dont l'équipe est propriétaire, pas ceux dont seuls ses membres le sont. **Moi** et **Mes équipes** y viennent en tête, comme sur chaque liste : choisissez **Mes équipes** pour voir ce dont les équipes dont vous êtes membre sont propriétaires. Un lien les garde tels quels, si bien que chaque personne qui l'ouvre voit les siens.

Tant que l'accueil est filtré, le titre, les cinq nombres, **Attention requise** et **Maintenance à venir** ne comptent que ce qui correspond, et la ligne sous le titre le dit. Ils se mettent toujours à jour quand quelque chose change, y compris quand quelqu'un ajoute un propriétaire à un incident ou à une alerte, ou en retire un. Chaque nombre et **Tout afficher** ouvrent leur liste avec la même puce **Propriétaire**, de sorte que la liste montre ce que l'accueil a compté. Quand rien d'ouvert ne correspond, le titre affiche **Rien d'ouvert ne correspond au filtre de propriétaire**. **Votre projet** et **Explorer OneUptime** montrent toujours tout le projet, tout comme le nombre de moniteurs et de SLO qui distingue un projet vide d'un projet en bonne santé. Les dossiers de sécurité, les exécutions de playbook, les problèmes de données, les exceptions et les analyses IA n'ont pas de propriétaires : **Attention requise** les laisse donc de côté tant que l'accueil est filtré, ainsi que **Configuration**. Le filtre ne vous montre jamais plus que ce que vous pouviez voir avant : un incident privé reste visible uniquement par les personnes autorisées à le voir.

Le filtre est gardé dans l'adresse de la page : ajoutez un accueil filtré à vos favoris, partagez-le, ou ouvrez une liste depuis l'accueil puis revenez en arrière, et l'accueil est toujours filtré. L'accueil s'en souvient aussi pour vous : il est encore en place la prochaine fois que vous l'ouvrez. **Tout effacer** affiche de nouveau tout le projet. La puce est proposée aux personnes autorisées à voir à qui appartiennent les incidents, les alertes, les moniteurs, les maintenances planifiées et les SLO. Pour les autres, l'accueil n'a pas de puce, et un lien vers un accueil filtré affiche tout le projet.

### La liste de bienvenue

La première fois qu'un Propriétaire du projet ou un Administrateur du projet ouvre l'accueil d'un nouveau projet, la carte le salue par son prénom et demande **Que voulez-vous faire en premier ?** Choisissez un ou plusieurs objectifs, par exemple **Savoir quand mon site web ou mon API est en panne**, puis cliquez sur **Continuer** : la liste contient alors les étapes dont ces objectifs ont besoin. Pendant que vous choisissez, elle indique combien d'étapes cela représente et combien de temps elles prennent environ. **Je regarde simplement** vous amène plutôt directement au reste de l'accueil, et laisse une ligne pour afficher de nouveau la liste. Pour répondre à nouveau plus tard, cliquez sur **Modifier** dans la liste. Un projet qui utilise déjà des moniteurs, de la télémétrie ou l'astreinte n'est pas interrogé.

Chaque étape se coche d'elle-même quand la chose fonctionne, pas quand un enregistrement existe, et toutes les personnes qui configurent le projet voient la même liste, sur chaque appareil :

| Étape | Terminée quand | Ouvre |
| --- | --- | --- |
| **Importer depuis votre outil actuel** | Une importation depuis un autre outil se termine. | **Importer depuis un autre outil** |
| **Créez votre premier moniteur** | Sa première vérification arrive. | La configuration guidée **Savoir quand mon site web ou mon API est en panne**, ou la liste **Moniteurs** pour quelqu'un qui ne peut pas créer de moniteurs. |
| **Connecter un serveur ou un cluster** | Ses premières métriques arrivent. | La configuration guidée **Connecter vos serveurs, Kubernetes ou le cloud** |
| **Envoyer vos premiers logs, métriques ou traces** | Les premiers logs, métriques, traces, exceptions ou profils du projet arrivent. | La configuration guidée **Envoyer des journaux, des métriques et des traces, puis être alerté** |
| **Configurez une politique d'astreinte** | Une alerte de test est acquittée, une alerte joint quelqu'un, ou une règle d'astreinte ou un moniteur exécute une politique qui peut joindre quelqu'un. | La configuration guidée **Alerter la bonne personne quand quelque chose tombe en panne** |
| **Publiez une page de statut** | Une page de statut affiche un moniteur. | La configuration guidée **Publiez une page de statut**, ou la liste **Pages de statut** pour quelqu'un qui ne peut pas créer de pages de statut. |
| **Invitez votre équipe** | Quelqu'un accepte votre invitation. | **Utilisateurs** |

L'étape à faire en premier est marquée **Étape suivante**. Avec l'offre Free d'OneUptime Cloud, qui comprend une personne, **Invitez votre équipe** indique qu'il faut l'offre Growth, et ouvre **Facturation**. Sur un serveur auto-hébergé qui n'est pas encore configuré, ses administrateurs voient à la place la carte du serveur au-dessus de la liste, avec **Terminer la configuration**, qui ouvre le tableau de bord admin.

Chaque étape indique combien de temps elle prend environ, la liste indique le temps qu'il reste environ, et l'étape suivante a son propre bouton **Lancer**.

Une étape dont l'enregistrement existe mais ne fonctionne pas encore dit pourquoi en dessous, avec les mots de **Santé de la configuration** : une page de statut qui n'affiche aucun moniteur, un moniteur que rien ne vérifie, une politique d'astreinte que rien n'exécute ou qui ne joint personne, une invitation que personne n'a acceptée. L'étape ouvre alors la page qui corrige le problème et, quand c'est l'étape suivante, son bouton nomme la correction, par exemple **Ajouter des moniteurs**.

Une fois **Configurez une politique d'astreinte** cochée, et tant que seul l'e-mail peut vous alerter, **Être alerté par SMS ou par appel téléphonique** reste en dessous : le lien ouvre la configuration guidée **Alerter la bonne personne quand quelque chose tombe en panne**, pour ajouter votre téléphone ou l'app mobile. Seules les personnes autorisées à créer des politiques d'astreinte le voient.

Une configuration guidée fait tout le travail sur une seule page, étape par étape, et se termine par ce qu'elle a configuré et ce qu'il faut faire ensuite. Pour en rouvrir une plus tard, recherchez son nom.

À côté de ses étapes, une configuration guidée liste ce qu'elle met en place, coché au fur et à mesure, et indique combien de temps elle prend environ.

Sous les étapes, une ligne ouvre **Comment fonctionne OneUptime** : tout ce que fait OneUptime, et comment l'ensemble s'articule.

```mermaid title="Quand la liste de bienvenue s'affiche"
flowchart TB
    open["L'accueil s'ouvre"] --> answered{"Objectifs choisis<br/>ou ignorés ?"}
    answered -->|"Non"| question["Que voulez-vous<br/>faire en premier ?"]
    answered -->|"Oui"| hidden{"Masquée<br/>par vous ?"}
    hidden -->|"Oui"| line["Une ligne pour<br/>la réafficher"]
    hidden -->|"Non"| done{"Toutes les étapes<br/>terminées ?"}
    done -->|"Oui"| gone["À configurer ensuite,<br/>tant qu'il reste quelque chose"]
    done -->|"Non"| shown["La liste, avec<br/>les étapes restantes"]
```

La liste disparaît pour tout le monde une fois chaque étape terminée. Pour la masquer plus tôt, cliquez sur **Masquer** : elle n'est masquée que pour vous, sur chaque appareil, et une ligne reste avec **Afficher** et **Comment fonctionne OneUptime**. Les personnes invitées dans le projet comme membres ne voient pas la liste. **Comment fonctionne OneUptime** reste à un clic, dans n'importe quel projet : ouvrez-le depuis **Aide**, ou avec le bouton à côté de **Explorer OneUptime**.

Une fois la liste terminée, **À configurer ensuite** prend sa place sous le titre, comme une carte parmi les autres : les étapes essentielles que vos objectifs n'ont pas apportées, comme une page de statut et votre équipe, chacune jusqu'à ce qu'elle fonctionne, avec **Être alerté par SMS ou par appel téléphonique** en premier tant que seul l'e-mail peut vous alerter. Son **Masquer** la masque pour vous, sans laisser de ligne.

**Comment fonctionne OneUptime** s'ouvre sur **Comment tout s'articule** : les quatre étapes par lesquelles passe un problème, **Détecter**, **Réagir**, **Communiquer** et **Améliorer**, chacune avec les produits qui s'en chargent. Viennent ensuite les catégories du menu **Produits**, chacune avec ses produits et ce à quoi sert chacun : choisissez-en une, ou passez à la suivante avec les flèches du clavier ou **Suivant**. Cliquez sur un produit pour l'ouvrir. Les produits que votre projet masque n'y figurent pas.

### Attention requise

**Attention requise** liste par leur nom ce que les nombres comptent : les incidents ouverts, les alertes ouvertes, les moniteurs non opérationnels, les SLO à risque et les maintenances en cours, les plus urgents d'abord. Pour les produits qu'utilise votre projet, la section liste aussi les dossiers de sécurité ouverts, les exécutions de playbook en attente d'approbation, les problèmes ouverts de sécurité et d'observabilité des données, les exceptions non résolues et les nouvelles analyses IA. Chaque ligne affiche sa gravité ou son état, indique quand un incident ou une alerte a commencé et quand une maintenance se termine, et ouvre l'élément. Chaque type en montre jusqu'à cinq, avec **Tout afficher** pour le reste, qui ouvre la même liste que son nombre. Quand rien n'est ouvert, la section affiche **Rien ne nécessite votre attention**.

Parmi les incidents et les alertes, ce que personne n'a encore pris en compte vient en premier, en gras, comme un e-mail non lu. Dès que quelqu'un s'en charge, la ligne devient discrète. Les lignes des incidents, des alertes, des moniteurs, des SLO et des maintenances disent aussi à qui ils appartiennent, ou **Aucun propriétaire**. **À vous** signale ce qui vous revient : vous ou l'une de vos équipes en êtes propriétaire, vous y avez un rôle, ou vous êtes d'astreinte pour une politique d'astreinte qu'il déclenche.

### Santé de la configuration

Quand quelque chose dans la configuration du projet empêcherait de prévenir les bonnes personnes, **Attention requise** se termine par **Configuration** : le nombre de points à examiner. Cette ligne ouvre **Santé de la configuration**, qui commence par une ligne dans la couleur du constat le plus grave : combien de problèmes empêcheraient de prévenir les bonnes personnes, combien de points sont à corriger, ou **Rien à corriger**. En dessous, la page liste ce qui est mal configuré, le plus grave d'abord, sous **Les alertes n'arriveront pas**, **À corriger** et **Suggestions** : un moniteur qui n'alerte personne, une politique d'astreinte que rien ne déclenche, une personne qu'on ne peut pas alerter, les SMS désactivés, un planning d'astreinte où personne n'est de garde, une page de statut qui n'affiche aucun moniteur, un domaine personnalisé dont le certificat SSL n'a pas pu être émis, une clé d'ingestion avec laquelle aucune donnée n'est arrivée. Chaque constat dit en une phrase ce qui ne va pas, avec les noms de vos moniteurs, politiques et personnes en gras, les moniteurs ou politiques qu'il touche après **Concerne**, et juste en dessous le bouton qui ouvre sa correction. Deux se corrigent sur place, une fois qu'une boîte de dialogue a dit exactement ce qui va changer : **Activer les SMS** (ou les appels téléphoniques, WhatsApp ou Telegram), pour qui peut les activer, et **Créer une règle d'astreinte**, qui déclenche la politique d'astreinte que vous choisissez pour un moniteur qui n'alertait personne. Les constats d'un moniteur sont les ruptures que nomme sa carte **Quand il tombe en panne**, et une politique d'astreinte que rien ne déclenche, ou un domaine personnalisé qui n'ouvre pas sa page de statut, le dit aussi en haut de la page de la politique ou de la page de statut. Chaque propriétaire que, selon la carte, l'e-mail de création n'atteint jamais est aussi un constat à corriger, avec la même page pour y remédier. La propre configuration Twilio ou le propre serveur de messagerie d'un projet dont les messages échouent est un constat indiquant que les alertes n'arriveront pas, avec depuis quand il échoue et, pour les Propriétaires du projet et les Administrateurs du projet, ce qu'a dit Twilio ou le serveur de messagerie sous **Détails** : **Ouvrir la configuration Twilio** ou **Ouvrir les configurations SMTP personnalisées** ouvre son tableau. Une connexion Slack ou Microsoft Teams qui refuse les publications de OneUptime, comme une application désinstallée de Slack, est un constat indiquant que les alertes n'arriveront pas, et une règle de notification dont le canal refuse les publications, comme un canal archivé, est à corriger : chacun indique depuis quand et, pour qui peut lire la connexion ou la règle, ce qu'a dit Slack ou Microsoft Teams sous **Détails**. **Reconnecter** ouvre la page de l'espace de travail, et **Ouvrir les règles de notification** les règles de notification du projet. Un hôte, un cluster Kubernetes ou un hôte Docker qui envoie des données à OneUptime sans qu'aucun moniteur n'alerte dessus est une suggestion à part : **Ajouter des moniteurs** ouvre ses **Recommandations**, où ses moniteurs recommandés sont créés pour lui, ou pour tous ceux de son type à la fois. Un constat que votre équipe laisse tel quel exprès peut être masqué avec une raison, pour tout le monde, puis restauré depuis **Ignoré**. La recherche trouve la page sous le nom **Santé de la configuration**, et Demander à l'IA répond à « Ma configuration est-elle correcte ? » à partir d'elle.

### Votre projet

**Votre projet** compte les **Moniteurs**, les **Pages de statut**, les **Politiques d'astreinte**, les **SLO**, les **Services**, les **Tableaux de bord** et les **Flux de travail** du projet, sans les éléments archivés. Chaque ligne ouvre sa liste. Un type dont le projet n'a encore aucun élément affiche **Configurer** au lieu d'un nombre.

**Maintenance à venir** liste les trois prochaines fenêtres de maintenance planifiée, la plus proche d'abord. Elle n'apparaît pas quand rien n'est planifié.

### Explorer OneUptime

**Explorer OneUptime** présente les produits du menu **Produits** une catégorie à la fois, en commençant par les essentiels. Chaque produit indique à quoi il sert et s'ouvre quand vous cliquez dessus. Les produits que votre projet masque se trouvent dans son dernier onglet, **Plus de produits**, avec une note qui dit qu'ils fonctionnent toujours.

## Se repérer

Tout dans OneUptime se trouve sous **Produits** dans la barre du haut. Le menu présente ses groupes comme les lignes d'une seule liste, et s'ouvre toujours avec le premier d'entre eux, les essentiels, déplié : Moniteurs, Incidents, Alertes, Astreinte, Pages de statut, Maintenance planifiée et SLO. Chaque autre groupe (Observabilité, Sécurité, IA et code, Ressources, Infrastructure, Cloud, Tableaux de bord et automatisation et Paramètres) est replié en une ligne de la même liste. Chaque ligne nomme les produits du groupe et indique leur nombre. Cliquez sur une ligne pour la déplier ou la replier, ou atteignez-la avec les flèches et appuyez sur **Entrée**.

- **La recherche trouve tout.** Tapez dans le champ de recherche du menu pour trouver n'importe quel produit par son nom, par ce qu'il fait, ou par un mot familier comme `k8s` ou `RUM`. La recherche regarde aussi dans les groupes repliés.
- **Vous partez de là où vous êtes.** Le groupe de la page sur laquelle vous êtes se déplie tout seul, et les produits que vous avez ouverts récemment sont listés en haut.
- **Vos choix restent.** Le menu retient, dans votre navigateur, quels autres groupes vous avez dépliés ou repliés. Les essentiels sont de nouveau dépliés chaque fois que vous ouvrez le menu, même si vous les aviez repliés.
- **Sur un téléphone**, le bouton du menu liste les produits de la même façon : les essentiels dépliés en haut, et chaque autre groupe sous la forme d'une ligne qui s'ouvre d'un toucher.
- **Les produits que le projet n'utilise pas.** Un Propriétaire du projet ou un Administrateur du projet peut les masquer dans **Paramètres du projet → Basique → Produits**. Un produit masqué passe sous **Plus de produits**, la dernière ligne du menu : la recherche le trouve toujours, ses pages fonctionnent et ses données continuent d'arriver. Quand l'un d'eux commence à recevoir des données, l'accueil le signale aux personnes qui peuvent le réafficher.
- **Épingler.** Gardez un produit dans la barre supérieure, à côté d'**Accueil** et de **Produits** : appuyez sur l'épingle de sa carte dans le menu, ou sur **Épingler** à côté du titre de sa page. Vous pouvez en épingler cinq, et ils vous suivent dans chaque navigateur. Sur un téléphone, vos produits épinglés viennent en premier dans le menu.
- **Ce qui est utilisé.** Dans chaque groupe sauf les essentiels et les paramètres, les produits que votre projet utilise viennent en premier, et celui que vous n'avez pas encore configuré indique **Non configuré**. Sur OneUptime Cloud, un produit que votre offre n'inclut pas nomme l'offre qui l'inclut.

### Les barres du haut

Deux barres traversent le haut de chaque page.

| Où | Ce qu'il y a |
| --- | --- |
| En haut à gauche | Le sélecteur de projet : passer à un autre de vos projets, ou en créer un nouveau. |
| En haut à droite | **Rechercher** et **Demander à l'IA**, **D'astreinte** tant que vous êtes d'astreinte, la cloche de notifications avec [ce qui vous attend](#ce-que-compte-la-cloche), **Aide**, et votre photo, qui ouvre le menu de votre [compte](/docs/introduction/your-account). |
| En dessous | **Accueil** et **Produits** à gauche, **Paramètres utilisateur** à droite : comment OneUptime vous joint dans ce projet. |

**Aide** commence par ce qui aide à apprendre : **Démarrage rapide**, **Comment fonctionne OneUptime**, **Glossaire** et cette documentation (**Documentation**). En dessous viennent la liste **Raccourcis clavier** et le support par e-mail et sur Slack. Sur une tablette ou dans une fenêtre étroite, **Demander à l'IA** disparaît pour gagner de la place : vous le trouvez parmi les actions de **Rechercher**. Sur un téléphone, **Rechercher** et **Aide** passent tout en haut de la liste du bouton de menu, **Aide** juste sous **Rechercher** ; la cloche et votre photo restent.

Un mot souligné de pointillés, comme **Sondes** dans le formulaire d'un nouveau moniteur, dit ce qu'il signifie quand vous le survolez, l'atteignez avec Tab ou le touchez. Son lien **Lire la suite** ouvre le mot dans le [Glossaire](/docs/introduction/glossary).

### Ce que compte la cloche

La cloche compte les incidents, les alertes et les épisodes que personne n'a encore pris en compte, dans tous les projets auxquels vous appartenez, et sépare les vôtres de ceux des autres.

| Sur la cloche | Ce que cela veut dire |
| --- | --- |
| Un nombre rouge | Autant vous attendent : vous ou l'une de vos équipes en êtes propriétaire, ou de l'épisode dont ils font partie, vous y tenez un [rôle d'incident](/docs/incidents/settings#rôles-dincident), ou vous êtes de garde pour une politique d'astreinte qu'ils alertent. Celui qui n'est à personne et n'alerte personne attend tout le monde : il est donc aussi dans votre nombre. |
| Un point | Rien ne vous attend, mais d'autres ont quelque chose à prendre en compte, ou il reste quelque chose d'ouvert dans un produit que vous utilisez. |
| Rien | Il ne reste rien à prendre en compte. |

Cliquez sur la cloche pour voir ce qu'il y a derrière le nombre : **En attente de votre part**, puis **En attente d'autres personnes**. Chaque ligne ouvre la liste de ce qu'elle a compté, exactement, dans tous vos projets : **Incidents actifs**, **Alertes actives** ou la liste de leurs épisodes. Là, **Tous**, **Non pris en compte**, **En attente de votre part** et **En attente d'autres personnes** sont à un clic l'un de l'autre. Ce que quelqu'un prend en compte quitte la cloche en quelques secondes, et reste sur sa liste jusqu'à sa résolution.

La cloche contient aussi vos invitations en attente et, sous **Dans ce projet**, ce qui reste ouvert dans les produits que vous utilisez, comme les exceptions non résolues. Rien de cela n'est dans le nombre rouge.

### Pages et listes

Au-dessus du titre de chaque page, un fil comme *Projet › Docker › Paramètres › Règles de propriétaire* indique où se trouve la page. Chaque étape avant la dernière ouvre sa page.

- **Les listes se tiennent à jour d'elles-mêmes.** Quand un incident, une alerte, un moniteur ou un événement de maintenance est créé, modifié ou supprimé n'importe où, les listes d'incidents, d'alertes, d'épisodes, de moniteurs et d'événements de maintenance l'affichent en quelques secondes, sans actualiser, tout comme les nombres à côté d'elles dans les menus latéraux. Les nombres de la cloche, et les listes **Incidents actifs**, **Alertes actives**, **Épisodes d'incident actifs** et **Épisodes d'alerte actifs**, suivent tous les projets dont vous faites partie, pas seulement celui qui est ouvert. Tant que vous êtes au milieu de quelque chose sur une liste, par exemple des lignes cochées ou une boîte de dialogue ouverte, elle attend et se met à jour quand vous avez terminé.
- **Sur un téléphone, les puces de filtre se replient** derrière **Filtre**, pour que la liste commence plus haut. Les puces que vous avez définies restent visibles, avec **Tout effacer**. Appuyez sur **Filtre** pour voir toutes les puces, et à nouveau pour les replier.
- **Les listes se souviennent de vos filtres.** L'accueil et les listes d'incidents, d'alertes, de leurs épisodes, de moniteurs, de politiques d'astreinte, de plannings d'astreinte et de politiques d'appels entrants s'ouvrent avec les derniers filtres que vous y avez définis, propres à chaque projet. Les puces montrent ce qui est défini, et **Tout effacer** l'efface aussi pour la prochaine fois. Un lien qui définit ses propres filtres affiche ceux-là et laisse les vôtres tels quels. Ils sont gardés dans ce navigateur jusqu'à ce que vous vous déconnectiez. Une recherche n'est pas gardée.
- **Moi** et **Mes équipes** viennent en tête du filtre **Propriétaire** de toute liste avec des propriétaires, comme les incidents, les alertes, les moniteurs et les stratégies d'astreinte : **Moi** trouve ce dont vous êtes propriétaire, et **Mes équipes** ce dont les équipes dont vous êtes membre sont propriétaires. Un lien ou une vue enregistrée les garde tels quels, si bien que chaque personne qui l'ouvre voit les siens, et **Mes équipes** vous suit quand vous rejoignez des équipes et les quittez. Tant que vous n'êtes dans aucune équipe, **Mes équipes** n'est pas proposé.
- L'option **Colonnes** du menu **⋯** d'une liste choisit les colonnes que la liste affiche et leur ordre, et les garde pour vous dans ce navigateur. Un Propriétaire du projet ou un Administrateur du projet peut aussi y cocher **Afficher ces colonnes pour tout le monde dans ce projet** : quiconque n'a pas choisi ses propres colonnes pour cette liste les voit, et **Réinitialiser aux valeurs par défaut du projet** remet les vôtres sur celles-ci.
- L'option **Lignes compactes**, dans le même menu, affiche les lignes de chaque liste moins hautes, si bien qu'une longue liste en montre environ un cinquième de plus. Ce choix est gardé dans ce navigateur.
- **Créé par** et **Créé** disent qui a créé chaque enregistrement d'une liste, et quand. Ce sont deux colonnes de plus sous **Colonnes**, désactivées tant que vous ne les activez pas, dans toute liste de choses que l'on crée, comme les moniteurs, les pages de statut et les flux de travail. **Créé par** nomme la personne, la clé API ou le flux de travail, ou **OneUptime** pour ce qu'il a ajouté de lui-même. Une liste avec un bouton **Filtre** filtre aussi par **Créé par**, même pour quelqu'un qui a quitté le projet.
- **Sur un téléphone, ou dans une carte trop étroite pour ses lignes, une liste s'affiche en cartes, une par ligne.** Le bandeau au-dessus indique leur ordre, par exemple **Trié par Nom** : appuyez dessus pour choisir la colonne de tri, et **Croissant** ou **Décroissant**.
- **Les pages d'un incident commencent par son numéro.** Son titre, son étape dans le fil et l'onglet du navigateur affichent `INC-42 Checkout is down`, de même que les boîtes de dialogue qui le nomment, si bien que les incidents qui partagent un titre se distinguent. Les alertes, les événements de maintenance et les épisodes font de même.

## Rechercher une page, un paramètre ou une action

Appuyez sur **Cmd+K** (Mac) ou **Ctrl+K** (Windows et Linux), ou cliquez sur l'icône de recherche dans la barre du haut, et commencez à taper. La recherche trouve :

- **Chaque page des menus**, sous le nom que le menu lui donne : Clés API, Supprimer le projet, Plannings d'astreinte, Gravité de l'incident, vos propres Méthodes de notification. Chaque résultat indique où il se trouve, par exemple *Paramètres du projet › Avancé*, si bien que les pages qui portent le même nom (Champs personnalisés dans Incidents, Alertes et Moniteurs) se distinguent facilement.
- **Les paramètres d'une page**, sous le nom qu'affiche leur carte ou leur interrupteur : *Exiger le SSO pour la connexion* trouve SSO, et *Configurations SMTP personnalisées* trouve Canaux de notification. Tapez le nom en anglais ou dans votre langue.
- **Actions**, d'après ce que vous voulez faire : Déclarer un incident, Créer un moniteur, ou Supprimer le projet, qui ouvre la Zone de danger. Créer une page de statut, Créer une politique d'astreinte, Créer un planning d'astreinte, Créer un tableau de bord, Créer un flux de travail et Inviter un utilisateur ouvrent le formulaire sur leur liste. Une action qui modifie quelque chose n'est proposée qu'aux personnes autorisées à la faire.
- **Vos moniteurs, incidents, alertes, pages de statut et politiques d'astreinte**, par leur nom, et les incidents et les alertes aussi par leur numéro, comme `INC-42`. Chaque résultat d'incident ou d'alerte commence par son numéro, si bien que deux du même titre se distinguent.
- **Les personnes de votre projet**, par nom ou e-mail, sous Utilisateurs : chacune ouvre la page de cette personne. Vous trouvez les personnes que la page Utilisateurs vous montre.
- **Les pages propres à un enregistrement** : sur une page de statut, *sso* ouvre sa page Authentification unique. Partout ailleurs, ajoutez le nom de l'enregistrement ou son type : *status page sso*, ou *acme subscribers* pour les abonnés d'une page de statut nommée Acme. Seuls les enregistrements que vous pouvez voir sont proposés, et une page renommée se trouve encore par son ancien nom, comme *advanced settings*.
- **La documentation**, dans un groupe *Documentation* sous tout le reste : les pages et les sections dont les mots correspondent à ce que vous tapez, dans votre langue, même avec une faute de frappe. Chacune s'ouvre dans un nouvel onglet, pour que vous gardiez votre place.

La recherche lit ce que vous tapez comme vous l'entendez :

- La casse, les accents, les espaces et les traits d'union ne comptent pas : *on-call*, *on call* et *oncall* trouvent les mêmes pages, et les mots peuvent venir dans n'importe quel ordre.
- Elle connaît d'autres mots pour de nombreuses pages, en anglais : *pager* ou *escalation* pour Politiques d'astreinte, *rota* pour Plannings d'astreinte, *2fa* pour l'authentification à deux facteurs, *remove project* pour Supprimer le projet.
- Ajoutez le nom du produit pour affiner une recherche : *incident custom fields* trouve la page Champs personnalisés des incidents.
- Une petite faute de frappe, comme *incidnet*, trouve quand même ce que vous vouliez quand rien ne correspond tel quel.

Avec le champ de recherche vide, la recherche liste les pages ouvertes récemment, les actions et les produits.

## Raccourcis clavier

Appuyez sur `?` n'importe où dans le tableau de bord pour voir tous les raccourcis, ou ouvrez **Aide** et choisissez **Raccourcis clavier**. Sur un Mac, `Mod` est la touche Commande ; sous Windows et Linux, c'est Ctrl.

| Touches | Ce qu'elles font |
| --- | --- |
| `Mod` + `K` | Ouvrir la palette de commandes : rechercher n'importe quelle page, paramètre ou action. |
| `Mod` + `I` | Demander à l'IA au sujet de ce que vous regardez. |
| `/` | Rechercher dans la liste de cette page. |
| `?` | Afficher les raccourcis clavier. |
| `Esc` | Fermer une boîte de dialogue ou un panneau. |

### Aller à un produit

Appuyez sur `g`, puis sur une lettre, pour aller directement à un produit. Appuyez sur la lettre dans les 1,5 secondes qui suivent `g`.

| Touches | Va à |
| --- | --- |
| `g` puis `h` | Accueil |
| `g` puis `m` | Moniteurs |
| `g` puis `i` | Incidents |
| `g` puis `a` | Alertes |
| `g` puis `o` | Astreinte |
| `g` puis `s` | Pages de statut |
| `g` puis `e` | Maintenance planifiée |
| `g` puis `d` | Tableaux de bord |
| `g` puis `l` | Journaux |
| `g` puis `t` | Traces |
| `g` puis `p` | Paramètres du projet |

Les raccourcis ne vous gênent pas. `?`, `/` et `g` ne font rien pendant que vous tapez dans un champ, et rien ne vous fait quitter la page tant qu'une boîte de dialogue est ouverte : une touche accidentelle ne peut pas vous faire perdre un formulaire à moitié rempli. Tout autre produit est à une recherche de vous avec `Mod` + `K`.

### Sur un incident, une alerte ou un épisode

Ces touches fonctionnent sur la page d'un incident, d'une alerte ou de l'un de leurs épisodes. Elles font la même chose que les boutons de son en-tête et demandent confirmation avant de changer quoi que ce soit.

| Touches | Ce qu'elles font |
| --- | --- |
| `a` | Le prendre en compte. |
| `n` | Le faire passer à l'état suivant. |
| `r` | Le résoudre. |
| `u` | Publier une mise à jour. |

## Étapes suivantes

:::cards
- [Démarrage rapide](/docs/introduction/quickstart): Suivre la liste de bienvenue, étape par étape.
- [Votre compte](/docs/introduction/your-account): Votre profil, la sécurité de votre connexion, la langue et le thème.
- [Demander à l'IA](/docs/ai/ask-ai): Ce que l'IA peut vous répondre et faire pour vous.
- [Concepts clés](/docs/introduction/core-concepts): Ce que sont les moniteurs, les incidents, les alertes et l'astreinte.
:::
