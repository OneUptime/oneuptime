# Utilisateurs, équipes et autorisations

Tout dans OneUptime vit à l'intérieur d'un **projet**. Qui peut y faire quoi se ramène à trois choses : les **utilisateurs** qui en font partie, les **équipes** auxquelles ils appartiennent et les **autorisations** accordées à ces équipes.

> [!IMPORTANT]
> **Les utilisateurs ne détiennent jamais d'autorisations directement.** L'accès d'un utilisateur est l'union des autorisations de toutes les équipes auxquelles il appartient dans ce projet. Pour changer ce que quelqu'un peut faire, vous changez son appartenance à une équipe ou les autorisations de cette équipe.

Les **propriétaires** relèvent d'une autre idée. Un propriétaire est la personne responsable d'une ressource précise — un moniteur, un incident, un tableau de bord. Les propriétaires sont notifiés au sujet de leurs ressources, et les autorisations peuvent facultativement être restreintes à « uniquement ce que je possède ».

## Comment fonctionne l'accès

```mermaid title="Comment une personne et une clé d'API obtiennent un accès"
flowchart TB
    User["Un utilisateur<br/>(un compte)"]
    subgraph Project["Un projet"]
        direction TB
        Key["Une clé d'API"]
        Team["Équipe"]
        Allow["Autorisations<br/>accordées,<br/>chacune avec<br/>une portée :<br/>Toutes,<br/>Possédées ou<br/>Étiquettes"]
        Block["Autorisations<br/>bloquées,<br/>qui l'emportent<br/>toujours"]
        KeyRules["Les autorisations<br/>accordées<br/>et bloquées<br/>de la clé"]
        Resources["Moniteurs,<br/>incidents,<br/>pages de<br/>statut et plus"]
    end
    User -->|"membre de"| Team
    Team --> Allow
    Team --> Block
    Key --> KeyRules
    Allow -->|"atteignent"| Resources
    KeyRules -->|"atteignent"| Resources
    Block -.->|"retirent"| Resources
    Allow ~~~ Block
```

| Concept | Ce que c'est |
| --- | --- |
| Utilisateur | Un compte OneUptime unique. Une connexion, autant de projets que nécessaire. |
| Projet | La frontière du locataire. Moniteurs, incidents, équipes et données appartiennent à un seul projet. |
| Équipe | Un groupe nommé au sein d'un projet, porteur des autorisations. |
| Membre d'équipe | Un utilisateur invité dans une équipe et ayant accepté. |
| Autorisation | Une capacité unique, p. ex. `CreateProjectMonitor`, ou un rôle qui en regroupe plusieurs, p. ex. `MonitorAdmin`. |
| Rôle personnalisé | Un ensemble d'autorisations que vous nommez une fois et donnez à des équipes et des clés API. |
| Portée | Jusqu'où va une autorisation accordée : toutes les ressources, seulement celles possédées, ou seulement celles étiquetées. |
| Propriétaire | Un utilisateur ou une équipe désigné responsable d'une ressource précise. |
| Étiquette | Un marqueur posé sur les ressources, utilisé pour restreindre les autorisations et pour organiser. |

## Utilisateurs

Un compte utilisateur est global à l'instance OneUptime — la même connexion fonctionne dans tous les projets où l'utilisateur a été invité.

Un utilisateur est « dans » un projet dès qu'il est membre d'**au moins une équipe** de ce projet. Il n'existe pas d'étape séparée « ajouter un utilisateur au projet » : inviter quelqu'un dans un projet, c'est l'inviter dans une équipe.

:::steps
1. Ouvrez **Utilisateurs** depuis le menu **Produits**, sous **Paramètres**, puis cliquez sur **Inviter un utilisateur**. La liste montre toutes les personnes du projet et leur statut d'invitation.
2. Saisissez son **E-mail**. Une personne qui n'a pas encore de compte OneUptime se voit aussi demander un **Nom**.
3. Choisissez son **Équipe**, qui décide de ce qu'elle peut faire, puis cliquez sur **Inviter**.
4. Elle accepte depuis la cloche en haut à droite, sur **Invitations au projet**, et fait dès lors partie du projet.
:::

- Les invitations créent un membre d'équipe en attente. L'utilisateur ne compte comme membre du projet — et n'obtient la moindre autorisation — **qu'après avoir accepté l'invitation.** Sur un serveur auto-hébergé qui [ajoute des personnes sans invitation](/docs/permissions/inviting-people#ajouter-des-personnes-sans-invitation), il compte comme tel aussitôt.
- **Inviter un utilisateur** démarre sur l'équipe des membres du projet : l'équipe qui détient `ProjectMember` pour tout le projet, soit **Members** si vous ne l'avez pas renommée. Choisissez une autre équipe pour donner à la personne plus ou moins d'accès. Rien n'est présélectionné si vous ne pourriez pas inviter vous-même dans cette équipe — inviter quelqu'un lui transmet les autorisations de l'équipe, et vous ne pouvez transmettre que des autorisations que vous détenez — ou si le projet n'a pas d'équipe de ce genre. Le tableau de bord d'administration démarre sur la même équipe partout où un administrateur de l'instance ajoute quelqu'un à un projet : **Inviter un utilisateur** sur un projet, **Ajouter à un projet** sur un utilisateur et sur plusieurs utilisateurs à la fois, et les projets rattachés à un [fournisseur SSO global](/docs/identity/global-sso).
- Retirer un utilisateur de toutes les équipes d'un projet lui retire l'accès à ce projet, dès sa requête suivante — y compris pendant qu'il est connecté. Son compte et ses autres projets ne sont pas touchés. Il est retiré des plannings d'astreinte, des règles d'escalade et des remplacements du projet, des rôles de ses incidents et épisodes ouverts et des propriétaires de ses ressources ; les incidents résolus gardent la trace de qui les possédait et les a menés.
- Sur une installation auto-hébergée, retirer à quelqu'un son accès d'administrateur principal dans l'Admin Dashboard le lui retire dès sa requête suivante — y compris pendant qu'il est connecté. Il reste connecté et garde les projets dont il est membre.
- Une personne qui quitte un projet ne reçoit plus ses notifications. Ses propres méthodes, règles et paramètres de notification pour le projet sont supprimés avec sa dernière équipe — e-mail, SMS, appel, WhatsApp, Telegram, push, webhook, Slack et Microsoft Teams, son récapitulatif par e-mail et l'e-mail pas encore envoyé, son numéro pour les appels entrants et ses rappels de garde —, si bien qu'en revenant elle repart des valeurs par défaut. Ce qui la nomme encore, comme l'utilisateur qu'une règle d'appel entrant appelle ou un propriétaire conservé sur un incident résolu, ne la notifie plus : rien n'est envoyé au nom d'un projet à quelqu'un qui n'en est pas membre, et une invitation en attente n'est pas encore une adhésion. Ces endroits affichent **N'est plus membre** à côté de son nom, pour que vous puissiez y mettre quelqu'un d'autre. Une personne invitée qui n'a pas encore accepté affiche plutôt **Invitation pas encore acceptée**. Si un remplacement transfère les alertes de quelqu'un à une personne qui a quitté le projet, c'est la personne qu'il couvre qui est alertée à la place. Quitter le projet déconnecte aussi les clients MCP que la personne avait connectés au projet, et son lien personnel vers le calendrier d'astreinte affiche dès lors un calendrier vide. Sur OneUptime Cloud, une personne qui revient par l'authentification unique (SSO) du projet la confirme de nouveau depuis sa messagerie.
- Si votre projet impose le SSO et qu'un utilisateur ne s'est pas encore authentifié auprès du fournisseur d'identité, il est traité comme un utilisateur SSO non autorisé et ne voit rien tant qu'il ne l'a pas fait. Voir [SSO](/docs/identity/sso).
- Avec SCIM configuré, votre fournisseur d'identité peut créer, mettre à jour et supprimer automatiquement les utilisateurs et leurs appartenances aux équipes. Voir [SCIM](/docs/identity/scim).

## Équipes

Les équipes sont le chemin par lequel les autorisations parviennent aux personnes. Chaque nouveau projet démarre avec trois :

| Équipe | Autorisation détenue | Modifiable |
| --- | --- | --- |
| Owners | `ProjectOwner` | Non. Compte toujours au moins un membre. |
| Admin | `ProjectAdmin` | Non |
| Members | `ProjectMember` | Oui — c'est un point de départ, modifiez-la librement |

Les équipes **Owners** et **Admin** sont volontairement verrouillées : leurs autorisations ne peuvent pas être modifiées et les équipes ne peuvent être ni supprimées ni renommées. C'est ce qui empêche un projet de se verrouiller lui-même par accident. L'équipe Owners doit toujours conserver au moins un membre.

`ProjectOwner` est le niveau d'accès le plus élevé : facturation, suppression du projet, et tout ce que peut faire un administrateur. `ProjectAdmin` couvre tout sauf la facturation et la suppression du projet.

Activer ou désactiver les SMS, les appels téléphoniques, WhatsApp ou Telegram pour le projet relève de la facturation, car chaque message coûte de l'argent. Seuls `ProjectOwner`, le rôle `BillingAdmin` (**Administrateur de la facturation**) et l'autorisation `ManageProjectBilling` (**Manage Billing**) peuvent modifier ces interrupteurs, dans **Paramètres du projet > Notifications > Canaux de notification** — pas `ProjectAdmin`.

Ajouter aux soldes prépayés du projet relève aussi de la facturation. Sur OneUptime Cloud, les SMS, les appels téléphoniques, WhatsApp et Telegram sont payés par le solde de **Paramètres du projet > Notifications > Canaux de notification**, et l'IA par les crédits IA de **Paramètres du projet > IA > Crédits IA**. Seul un Propriétaire du projet ou une personne disposant de **Manage Billing** peut y ajouter un montant ou modifier leur **Rechargement automatique** — un Administrateur du projet ne le peut pas. Un message sur un solde qui s'épuise indique qui peut y ajouter un montant, et seules ces personnes ont un bouton **Ajouter au solde** qui fonctionne ou un lien vers la page.

Créez autant d'équipes supplémentaires que vous voulez — « Astreinte Frontend », « Support », « Auditeurs en lecture seule » — et donnez à chacune les autorisations dont elle a besoin. Sur OneUptime Cloud, créer une équipe et modifier ses autorisations demande l'offre Scale.

**Créer une équipe** demande un nom et son **Accès**, c'est-à-dire ce que peuvent faire les membres de l'équipe :

| Accès | Ce que peuvent faire les membres de l'équipe |
| --- | --- |
| Administrateur du projet | Créer, modifier et supprimer tout ce qui se trouve dans le projet, ses paramètres compris. Pas la facturation, ni la suppression du projet. |
| Membre du projet | Créer, modifier et supprimer les moniteurs, les incidents, les pages de statut et les autres ressources du projet. |
| Lecteur | Tout lire dans le projet, et ne rien modifier. |
| Choisir les autorisations plus tard | Rien pour l'instant. Sélectionné au départ. |

:::steps
1. Ouvrez **Équipes** depuis le menu **Produits**, sous **Paramètres**, puis cliquez sur **Créer une équipe**.
2. Saisissez le **Nom** de l'équipe et choisissez son **Accès**. Un nom que porte déjà une autre équipe du projet est refusé, quels que soient sa casse ou ses espaces, afin que chaque sélecteur d'équipe distingue les équipes. La description se trouve sous **Plus de champs**.
3. Créez l'équipe. Une équipe dotée d'un rôle s'ouvre sur sa page **Membres**, prête pour inviter des personnes ; avec **Choisir les autorisations plus tard**, elle s'ouvre sur sa page **Autorisations**, où vous ajoutez un rôle plus étroit comme `IncidentMember`, ou des autorisations isolées.
:::

Le rôle que vous choisissez devient la première autorisation de l'équipe, pour toutes les ressources du projet, dès que l'équipe existe — exactement comme si vous l'aviez ajouté avec **Ajouter un rôle** sur la page Autorisations de l'équipe. Seuls les rôles que vous détenez vous-même vous sont proposés, car toute personne que vous invitez dans l'équipe reçoit ses autorisations ; une personne qui peut créer des équipes sans pouvoir changer ce qu'elles peuvent faire n'est pas interrogée. Si le rôle ne peut pas être ajouté, l'équipe est tout de même créée et un avis au-dessus de la liste renvoie vers elle.

Où le trouver : ouvrez une équipe depuis **Équipes** pour accéder à **Membres** et **Autorisations** ; ses rôles personnalisés et **Bloquer les autorisations** se trouvent sous **Plus de paramètres**, en bas de la page Autorisations, dont l'en-tête replié indique combien l'équipe en a de chaque. La liste **Équipes** marque une équipe qui porte le même nom qu'une autre équipe, datant d'avant l'obligation de noms distincts, avec **Même nom qu'une autre équipe**, et indique combien il y en a : comparez leurs membres, puis renommez l'une d'elles avec **Renommer** sur sa ligne.

La page d'une équipe a une carte **Utilisé par** : les politiques d'astreinte dont les règles d'escalade appellent l'équipe, et tout ce qu'elle possède, des moniteurs et pages de statut aux SLOs, tableaux de bord, infrastructure et incidents. Supprimer une équipe, sur sa page ou depuis la liste, le dit d'abord : ses politiques n'appellent plus ses membres, et elle ne les possède plus. Ce que vous ne pouvez pas ouvrir est compté, pas nommé.

## Autorisations

Une autorisation est une capacité unique. Il y a deux façons de les distribuer, toutes deux dans l'onglet **Autorisations** de l'équipe.

### Rôles

Un rôle regroupe tout un domaine du produit à l'un de trois niveaux :

- **Admin** — ce que fait le Member, plus la configuration propre au domaine, comme les gravités et états des incidents et des alertes, les statuts des moniteurs et les états de maintenance.
- **Member** — le travail quotidien : créer, modifier et supprimer les ressources du domaine, avec leurs notes, propriétaires et modèles. Pour les pages de statut et l'astreinte, le Member fait tout ce que fait l'Admin.
- **Viewer** — lecture seule.

`MonitorAdmin`, `IncidentMember`, `StatusPageViewer`, etc. Les rôles conviennent dans la quasi-totalité des cas — ils restent corrects à mesure que OneUptime ajoute des fonctionnalités, car une nouvelle table liée aux moniteurs est rattachée aux rôles moniteurs existants au lieu d'exiger une nouvelle attribution de votre part.

**Ajouter un rôle** demande d'abord jusqu'où le rôle s'étend. **Tout le projet** liste les quatre rôles qui couvrent tout le projet — Propriétaire du projet, Administrateur du projet, Membre du projet et Lecteur — chacun avec une ligne sur ce à quoi il sert. **Un domaine** liste les domaines, chacun avec l'icône de son produit : choisissez-en un, puis son niveau. **Rechercher des rôles** trouve n'importe quel rôle par son nom, son domaine ou ce qu'il fait.

Les flux de travail et les runbooks font exception. Tous deux exécutent du code dans votre projet — un flux de travail ses étapes, un runbook ses scripts sur vos Runners —, donc `WorkflowMember` ouvre les flux de travail et leurs exécutions et les lance à la main, et `RunbookMember` ouvre les runbooks et leurs exécutions et les exécute : il lance une exécution, termine ou ignore ses étapes et l'annule. Aucun des deux ne crée, ne modifie ni ne supprime ce qu'il exécute ; `WorkflowAdmin` et `RunbookAdmin` les construisent. Un rôle n'exécute que les runbooks que sa portée atteint : un `RunbookMember` limité à certaines étiquettes exécute les runbooks qui les portent. Voir [Autorisations des flux de travail](/docs/workflows/configuration#autorisations) et [Autorisations des runbooks](/docs/runbooks/configuration#autorisations).

Les règles d'un domaine (règles d'étiquettes, de propriétaires, d'astreinte, de regroupement et de rappel), les champs personnalisés, les SLA et les secrets relèvent de la configuration du projet : ils demandent `ProjectAdmin`, quel que soit le rôle de domaine de la personne. Il en va de même des clés API, des équipes et de leurs permissions, des étiquettes, du SSO et des domaines — les rôles Settings s'occupent des services, sondes, infrastructures et intégrations du projet, pas de qui peut faire quoi.

La facturation a trois rôles à elle. `BillingViewer` lit la facturation du projet — l'offre et l'abonnement, les factures, l'utilisation, les soldes, les crédits IA, les moyens de paiement et les coordonnées de facturation — et ne modifie rien. `BillingMember` télécharge en plus les factures et modifie les coordonnées de facturation. `BillingAdmin` fait ce que fait `BillingMember` et active ou désactive les SMS, les appels téléphoniques, WhatsApp et Telegram. Changer l'offre, les moyens de paiement ou les soldes, et payer les factures, demande `ProjectOwner` ou **Manage Billing** ; sur les pages de facturation, ces boutons sont verrouillés pour tous les autres et indiquent qui peut les utiliser.

Les {{PERMISSION_ROLE_COUNT}} rôles sont listés dans la [Référence des autorisations](/docs/permissions/reference).

### Niveaux de produit

Un niveau de produit donne à une équipe un seul produit, à un seul niveau, et rien d'autre du projet : `CloudAdmin`, `NetworkViewer`, `HostMember`. Chaque niveau fait sur les enregistrements propres au produit ce qu'un rôle de tout le projet fait sur tous les enregistrements :

- **Lecteur** y lit ce que lit le rôle Lecteur, et ne modifie rien.
- **Membre** crée, modifie et supprime aussi les enregistrements du produit, comme le fait un Membre du projet.
- **Administrateur** y fait aussi ce que fait un Administrateur du projet : les paramètres du produit, ses connexions et ses identifiants, et ses règles d'étiquettes et de propriétaires.

Un niveau n'atteint jamais un autre produit, ni les paramètres, les équipes, les membres, les clés d'API, le SSO ou la facturation du projet.

:::steps
1. Ouvrez la page **Autorisations** de l'équipe.
2. Sous **Accès aux produits**, choisissez un niveau pour chaque produit avec lequel l'équipe travaille. Videz le niveau d'un produit pour retirer ce produit à l'équipe.
:::

- **Les Moniteurs, les Incidents et les autres domaines qui ont leurs propres rôles** se donnent avec **Ajouter un rôle**, sous **Un domaine**. De même pour les rôles Telemetry, pour Journaux, Métriques, Traces, Profils et Exceptions, et pour les rôles Security.
- **IA / LLM, Inventaire et Formulaires** n'ont qu'un niveau Lecteur et un niveau Administrateur, car un Membre du projet n'y modifie rien.
- **Un niveau est une autorisation comme une autre.** Vous pouvez le limiter à certaines étiquettes ou aux enregistrements possédés dans le tableau des autorisations, le bloquer, le mettre dans un rôle personnalisé ou le donner à une clé d'API. Comme pour toute autorisation, vous ne pouvez donner un niveau que si vous le détenez vous-même, sauf si vous êtes Propriétaire du projet. Si un blocage vous retire une partie d'un niveau, vous ne pouvez pas non plus donner ce niveau ; un Propriétaire du projet le peut toujours, mais pas à une clé d'API. Un flux de travail agit en tant qu'Administrateur du projet, sauf si son réglage [Exécuter en tant que](/docs/workflows/configuration#exécuter-en-tant-que) indique autre chose ; il en va donc de même pour tout ce qui permet de construire des flux de travail dans tout le projet, comme Membre du projet ou `WorkflowAdmin`, si un blocage vous retire une partie d'Administrateur du projet.
- **Un niveau lit les enregistrements du produit, pas sa télémétrie.** Une équipe avec `HostViewer` voit les hôtes du projet, et a aussi besoin de `TelemetryViewer` pour leurs graphiques.
- **Les statuts de moniteur et les sondes sont communs à tout le projet.** Chaque membre lit le nom d'un statut, comme il lit les étiquettes. Quiconque peut configurer quelque chose pour lequel une sonde travaille, comme un équipement réseau, un vCenter ou une base de données, choisit pour cela l'une des sondes du projet.

### Autorisations granulaires

Chaque capacité individuelle est aussi attribuable seule — `CreateProjectMonitor`, `ReadProjectIncident`, `DeleteProjectStatusPage` et {{PERMISSION_TOTAL_COUNT}} autres. Utilisez-les quand un rôle est trop large et que vous devez n'accorder qu'une seule chose.

Une autorisation de modifier ou de supprimer n'atteint que ce que vous pouvez aussi lire : accordez donc avec elle l'autorisation de lecture correspondante — `EditProjectIncident` ne modifie aucun incident sans `ReadProjectIncident`. Un enregistrement lu à travers un autre, comme une note d'incident, demande aussi une autorisation de lire cet autre enregistrement : `ReadIncidentInternalNote` n'atteint aucune note sans une autorisation de lire les incidents, et `CreateIncidentInternalNote` n'ajoute une note qu'à un incident que vous pouvez lire. Les rôles comprennent déjà les deux.

Ce sont également les clés à utiliser pour créer des clés d'API, et celles qu'attendent l'API et le fournisseur Terraform.

La liste complète est dans la [Référence des autorisations](/docs/permissions/reference).

### Rôles personnalisés

Un rôle personnalisé est un ensemble d'autorisations que vous nommez une fois et donnez à des équipes et des clés API : par exemple un « Intervenant incidents » fait de `IncidentMember`, `AlertMember` et `OnCallViewer`, ou un « Chef d'équipe ». Chaque équipe et chaque clé à qui vous le donnez reçoit les mêmes autorisations, et vous les modifiez pour toutes à un seul endroit. Sur OneUptime Cloud, les rôles personnalisés demandent l'offre Scale, comme la modification des autorisations d'une équipe. En auto-hébergement, ils font partie de l'Enterprise Edition : sur la Community Edition, les rôles que vos équipes et vos clés API ont déjà continuent de s'appliquer, et peuvent être retirés d'une équipe ou d'une clé ou supprimés, mais pas créés ni modifiés.

:::steps
1. Ouvrez **Équipes** dans le menu **Produits**, sous **Paramètres**. Dépliez **Paramètres** dans le menu latéral, choisissez **Rôles** et cliquez sur **Créer : Rôle personnalisé**.
2. Saisissez son **Nom** et choisissez sous **Autorisations** les rôles intégrés qu'il regroupe, pour chaque ressource du projet. La description se trouve sous **Plus de champs**.
3. Créez le rôle. Il s'ouvre sur sa page, où **Ajouter un rôle** ajoute un autre rôle intégré et **Ajouter une permission** (dans le menu **⋯** de la carte) une autorisation unique, chacune avec une portée et des étiquettes, comme sur une équipe.
4. Cliquez sur **Donner à une équipe** sous **Équipes ayant ce rôle**, ou sur **Donner à une clé API** sous **Clés API ayant ce rôle**. La page **Autorisations** d'une équipe et la page d'une clé API proposent aussi **Ajouter un rôle personnalisé**, sous **Plus de paramètres**, et **Créer une équipe** et **Créer : Clé API** proposent sous **Accès** les rôles personnalisés que vous pourriez donner.
:::

- Les membres d'une équipe reçoivent chaque autorisation de ses rôles personnalisés, avec la même portée et les mêmes étiquettes, exactement comme si l'équipe les détenait elle-même. Un blocage sur l'équipe l'emporte toujours.
- Un rôle reste lié aux équipes et aux clés API qui l'ont : une modification les atteint toutes immédiatement, et la page du rôle indique combien d'équipes, de personnes et de clés cela représente. Il atteint aussi les flux de travail qui s'exécutent sous ce rôle, que la page du rôle liste dans **Flux de travail exécutés en tant que ce rôle**. **Supprimer** retire le rôle à une équipe ou à une clé. Supprimer le rôle lui-même retire ses autorisations à chaque équipe et chaque clé qui l'ont ; elles gardent tout le reste de ce qu'elles ont. Les flux de travail qui s'exécutent sous ce rôle s'arrêteraient, donc sa suppression les liste et demande sous quoi ils s'exécutent désormais : les autorisations par défaut, ou un autre rôle que vous pourriez donner à une équipe. Une personne qui ne peut pas modifier les flux de travail ne peut pas le supprimer tant qu'ils n'ont pas été changés.
- Vous ne pouvez mettre dans un rôle, et donner comme rôle à une équipe ou à une clé API, que ce que vous pourriez lui donner directement : un rôle contenant une autorisation que vous ne détenez pas avec une portée égale ou plus large, ou dont un blocage vous retire une partie, est refusé, et le refus nomme l'autorisation et le blocage. Un rôle ne contient jamais `ProjectOwner`, et **Owners** et **Admin** n'en reçoivent jamais.
- La page **Autorisations** d'une équipe et la page d'une clé API listent leurs rôles personnalisés sous **Plus de paramètres**, après leurs propres autorisations ; son en-tête replié indique combien ils en ont. Ce qu'un rôle donne se modifie sur la page du rôle, pas sur celle de l'équipe ou de la clé.
- Une clé API reçoit chaque autorisation de ses rôles personnalisés, avec les mêmes étiquettes, comme si la clé les détenait elle-même, et un blocage sur la clé l'emporte toujours. Une autorisation que le rôle limite à ce que quelqu'un possède ne donne rien à une clé : une clé ne possède rien.
- Les rôles intégrés sont listés sous **Rôles intégrés**, en bas de la page **Rôles**.

### Accorder et bloquer

Chaque équipe possède deux listes :

- **Autorisations** (accorder) — ce que cette équipe peut faire.
- **Bloquer les autorisations** — ce que cette équipe ne peut jamais faire, quelle que soit l'autorisation accordée.

Les deux se trouvent sur la page **Autorisations** de l'équipe. Peu d'équipes ont besoin d'un blocage, c'est pourquoi les autorisations bloquées sont repliées sous **Plus de paramètres**, en bas de la page.

> [!WARNING]
> **Le blocage l'emporte toujours.** Une entrée de blocage sans étiquette retire purement et simplement la capacité à l'équipe. Une entrée de blocage avec étiquettes ne la retire que pour les ressources portant ces étiquettes — pratique pour « cette équipe peut modifier les moniteurs, sauf ceux étiquetés Production ». Une exécution de runbook ne porte pas d'étiquettes : pour lancer des exécutions et les faire avancer, ce sont les étiquettes du runbook qui comptent.

Une autorisation ne peut pas porter d'étiquettes de restriction dans les deux listes à la fois ; OneUptime rejette la seconde avec une explication.

Les autorisations accordées à un utilisateur s'additionnent sur toutes ses équipes, mais un blocage s'applique à tout ce que fait l'utilisateur : un blocage sans étiquette sur une équipe retire la capacité même si une autre équipe l'accorde, et une entrée de blocage n'accorde jamais rien. Si quelqu'un a moins d'accès que prévu, cherchez un blocage dans chacune de ses équipes ; s'il en a plus, cherchez une autorisation dans chacune.

### Changer un état

Un incident, une alerte, un épisode d'alertes ou d'incidents et un événement de maintenance changent d'état, et un moniteur change de statut, par une nouvelle ligne dans leur chronologie des états. **Prendre en compte**, **Résoudre**, **Modifier l'état**, la page **Chronologie d'état**, l'API et les flux de travail en ajoutent tous une. L'ajouter demande l'autorisation de création de cette chronologie, avec une autorisation de lire l'enregistrement qu'elle modifie :

| Pour changer l'état de | Il faut |
| --- | --- |
| Un incident | **Create Incident State Timeline** |
| Une alerte | **Create Alert State Timeline** |
| Un épisode d'alertes | **Create Alert Episode State Timeline** |
| Un épisode d'incidents | **Create Incident Episode State Timeline** |
| Un événement de maintenance | **Create Scheduled Maintenance State Timeline** |
| Un moniteur (son statut) | **Create Monitor Status Timeline** |

L'enregistrement reçoit ensuite le nouvel état de OneUptime elle-même, avec ce qui l'accompagne, comme le moment où un épisode a été résolu ou celui où un événement de maintenance rappelle de nouveau ses abonnés. Un changement ne demande donc pas en plus une autorisation de modifier l'enregistrement : un rôle personnalisé avec **Create Incident State Timeline** mais sans **Edit Incident** change l'état d'un incident. Pour empêcher une équipe de changer des états, bloquez l'autorisation de création de la chronologie ; un blocage de **Edit Incident** laisse les changements d'état tels quels. Les étiquettes, les propriétaires et les enregistrements privés restreignent l'autorisation de création de la chronologie comme ils restreignent toute autre, à travers l'enregistrement dont elle change l'état : voir les règles de portée plus bas.

Seul l'état est écrit pour vous. Une note publiée avec un changement l'est en votre nom et demande l'autorisation propre à la note, comme décrit dans [Informer les abonnés de la page de statut d'un changement d'état](/docs/incidents/states-and-severities#prévenir-les-abonnés-de-la-page-de-statut-dun-changement-détat). Prendre en compte les alertes d'un incident pendant que vous le déclarez demande la même chose que de prendre en compte chacune d'elles sur sa propre page : **Create Alert State Timeline**, restreinte à travers chaque alerte, et pas **Edit Alert**. Voir [Prendre en compte les alertes en déclarant](/docs/incidents/linked-alerts#prendre-les-alertes-en-compte-en-déclarant).

## Portée : jusqu'où va une autorisation accordée

Chaque autorisation accordée l'est avec une portée : au moment de l'ajout, **Portée** se trouve sous **Plus de champs** et commence sur la première de ces réponses :

| Portée | Signification |
| --- | --- |
| Toutes les ressources du projet | La valeur par défaut, et ce dont la plupart des équipes ont besoin. L'autorisation s'applique à toutes les ressources correspondantes. |
| Uniquement les ressources qui leur appartiennent | L'autorisation ne s'applique qu'aux ressources appartenant à la personne qui agit ou à l'équipe à qui elle est donnée, pas aux ressources qui n'appartiennent qu'à une autre de ses équipes. |
| Uniquement les ressources portant certaines étiquettes | L'autorisation ne s'applique qu'aux ressources portant au moins une des étiquettes choisies. |

Un rôle se voit proposer les trois réponses. Une autorisation seule, ajoutée avec **Ajouter une permission**, se voit proposer une portée partout où une portée la restreint, avec seulement les réponses qui la restreignent : **Create Workflow** peut être limitée aux flux de travail qu'une équipe possède, ou à certaines étiquettes, tout comme **Edit Workflow**, tandis qu'une autorisation sur quelque chose que tout le monde partage, comme **Create Label**, ne propose aucune portée, car aucune ne la restreindrait. L'autorisation seule d'une clé d'API prend des étiquettes partout où les étiquettes la restreignent. Un blocage n'est jamais limité aux ressources possédées : il retire une autorisation partout ou, avec des étiquettes, sur les ressources qui les portent.

**Possédées** est le moyen le plus simple de construire un modèle « chacun s'occupe de ses propres services » : donnez à une équipe `MonitorAdmin` avec la portée Possédées, puis faites de cette équipe le propriétaire des moniteurs dont elle a la charge. Cela restreint toutes les ressources pouvant avoir des propriétaires — moniteurs, incidents, tableaux de bord, services, groupes de moniteurs, plannings d'astreinte, etc. — et ce qui leur appartient, comme les couches d'un planning. Les sondes, les Runners, les agents IA, les plannings d'astreinte, les sites réseau et les modèles d'incident et de maintenance sont ce avec quoi d'autres ressources sont configurées : une autorisation en portée Possédées les lit donc toujours tous, et vous pouvez choisir n'importe lequel ; elle ne modifie et ne supprime que ceux dont vous ou vos équipes êtes propriétaires. La clé d'un Runner, qui permet à quiconque la détient d'agir comme ce Runner, ne s'affiche que sur les Runners dont vous ou vos équipes êtes propriétaires. La configuration du projet (états d'incident, étiquettes) n'a pas de propriétaire ; un rôle en portée Possédées s'y comporte donc normalement. Les pages propres à Data Observability respectent aussi votre portée : la **Vue d'ensemble**, **Problèmes** et le nombre à côté de **Vue d'ensemble** comptent et listent seulement les tables, contrôles et pipelines que vous pouvez lire, et une action sur une table ou un contrôle, comme **Exécuter maintenant**, ne vaut que pour une table ou un contrôle que vous pouvez lire ou modifier.

L'autorisation avec la portée Possédées d'une équipe atteint ce qui appartient à cette équipe, pas ce qui appartient aux autres équipes de la personne. Quelqu'un qui fait partie de deux équipes, l'une avec `IncidentMember` en portée Possédées et l'autre avec `Viewer` en portée Possédées, modifie les incidents qui appartiennent à la première équipe et les siens, et ne fait que consulter les incidents qui appartiennent à la seconde. Une autorisation avec la portée Possédées n'ajoute aussi des propriétaires qu'aux ressources appartenant à la personne ou à l'équipe à qui elle est donnée : on ne peut donc pas faire de la première équipe un propriétaire des incidents de la seconde pour contourner cette règle. L'autorisation avec la portée Possédées d'un rôle personnalisé atteint ce qui appartient à chaque équipe à qui le rôle est donné.

**Étiquettes** est la version plus manuelle de la même idée : marquez les ressources, puis accordez des autorisations restreintes à ces marqueurs.

Un détail que seules les personnes autorisées à modifier une ressource peuvent lire, comme les clés secrètes d'un moniteur, la clé d'un Runner, l'URL de webhook d'un flux de travail ou les identifiants SNMP d'un équipement réseau, suit lui aussi les étiquettes. Avec `Viewer` sur tout le projet et `ProjectMember` limité à l'étiquette Production, vous ouvrez tous les moniteurs, et ne voyez les clés secrètes que des moniteurs portant l'étiquette Production. Un filtre sur un tel détail n'atteint que les ressources où vous pouvez le voir, et un tri sur ce détail est refusé : une liste ne propose pas ce tri, et le (i) à côté de son nom explique pourquoi. Dans un formulaire de modification, un tel détail que vous ne pouvez pas voir sur cette ressource est vide au départ, et le laisser vide conserve ce qui est enregistré. Il en va de même quand OneUptime liste des ressources de tous vos projets, chaque projet selon vos autorisations dans ce projet, et quand un détail est lu à travers une autre ressource, comme le rapport qu'une sonde tient sur son récepteur de traps SNMP et qu'affiche la **Vue d'ensemble** d'un équipement réseau : vous ne le voyez que là où votre autorisation de le lire l'atteint.

**Un détail d'une ressource affiché sur une autre suit les autorisations de la première.** La sensibilité, l'exposition et le score de risque d'un magasin de données, qu'affichent ses tables, problèmes, détections, accès et analyses, ne sont lus que là où vous pouvez les lire sur le magasin lui-même : avec une autorisation limitée à certaines étiquettes, sur les magasins qui portent l'une d'elles ; en portée Possédées, sur les magasins dont vous ou vos équipes êtes propriétaires ; et jamais sur un magasin portant une étiquette qu'un blocage retire. Il en va de même pour chaque détail de ce genre, comme les décomptes d'une analyse sur les détections qu'elle a vérifiées, l'ID d'un compte cloud sur ses magasins de données et le statut d'une exécution de playbook sur les blocages qu'elle a faits, que vous ne lisez que si vous pouvez lire le dossier de sécurité pour lequel elle s'est exécutée. Ailleurs, le détail reste vide, et n'est jamais affiché comme ce qu'il n'est pas. Filtrer une liste selon un tel détail, comme les tables selon le score de risque de leur magasin, ne trouve que les ressources où vous pouvez le lire, et trier selon lui est refusé tant que la liste en contient une où vous ne le pouvez pas.

**Le Dashboard verrouille ce que votre autorisation n'atteint pas, et dit pourquoi.** Sur une ressource hors de sa portée, **Modifier** et **Supprimer** sont verrouillés, en indiquant les étiquettes auxquelles votre autorisation est limitée, qu'elle est limitée aux ressources dont vous ou vos équipes êtes propriétaires, ou les deux. Il en va de même pour ce qui appartient à la ressource, comme ses propriétaires : sur un moniteur hors de vos étiquettes, ou sur un moniteur dont ni vous ni vos équipes n'êtes propriétaires quand votre autorisation est en portée Possédées, **Ajouter un propriétaire** est verrouillé et les propriétaires ne peuvent pas être retirés. Ce qui appartient à un moniteur mais nomme aussi une autre ressource dotée de ses propres étiquettes, comme les sondes qui le vérifient, ou les moniteurs d'une page de statut, est verrouillé selon les étiquettes des deux : une autorisation limitée à des étiquettes l'atteint par l'une ou l'autre, et un blocage avec des étiquettes le retire par l'une ou l'autre. Ainsi, **Supprimer** sur une sonde est verrouillé quand ni le moniteur ni la sonde ne porte une étiquette à laquelle votre autorisation est limitée, en le disant, et quand l'un des deux porte une étiquette qu'un blocage retire, en disant laquelle. L'ajout d'une sonde est décidé à l'enregistrement, car la sonde est choisie dans le formulaire, tout comme une ligne qui nomme une ressource que vous ne pouvez pas lire. Pour savoir si vous êtes propriétaire d'une ressource, sa page demande une fois à OneUptime qui en est propriétaire, et ne propose les boutons qui dépendent de la réponse qu'une fois celle-ci arrivée ; une liste le demande une fois pour les lignes affichées à l'écran. Les listes verrouillent chaque ligne de la même façon, et la suppression de plusieurs lignes à la fois laisse de côté celles que vous ne pouvez pas supprimer, en indiquant pourquoi.

**Agir sur tout le projet demande une autorisation qui l'atteint.** **Exécuter maintenant** d'une règle applique la règle à chaque ressource du projet, et les règles d'affectation de site, d'étiquette d'appareil et d'importation automatique d'un réseau à chaque appareil réseau ou analyse ; cela demande donc des autorisations dont la portée couvre toutes les ressources du projet : une autorisation restreinte à des étiquettes ou aux ressources possédées ne suffit pas, et un blocage avec étiquettes sur les ressources qu'une exécution modifie refuse l'exécution, car elle modifierait aussi les ressources qui portent ces étiquettes. Un remplacement d'utilisateur global s'applique à toutes les politiques d'astreinte, si bien que l'ajouter ou le supprimer demande de la même façon l'autorisation des remplacements dont la portée couvre toutes les ressources du projet ; une équipe dont la portée se limite à ce qu'elle possède, ou à certaines étiquettes, ajoute des remplacements sur ces plannings et ces politiques. Voir [Qui peut ajouter des remplacements](/docs/on-call/user-overrides#qui-peut-ajouter-des-remplacements). Un calendrier de jours fériés est partagé par tout le projet, si bien qu'en créer, en modifier ou en supprimer un, ou l'un de ses jours fériés, demande aussi l'autorisation des plannings d'astreinte dont la portée couvre toutes les ressources du projet ; une équipe dont la portée est plus étroite choisit toujours un calendrier pour les couches de ses propres plannings. Voir [Jours fériés](/docs/on-call/schedules#jours-fériés).

Certains rôles sont projet-entier par définition et n'offrent aucune portée, car les restreindre n'aurait pas de sens — « Administrateur de la facturation, mais seulement pour la facturation que je possède » ne décrit rien :

{{PERMISSION_SCOPE_EXEMPT_ROLES}}

## Propriétaires

Un propriétaire est un utilisateur ou une équipe rattaché à une ressource précise. La plupart des ressources représentant quelque chose que vous exploitez — moniteurs, incidents, alertes, événements de maintenance, politiques d'astreinte, tableaux de bord, services, pages de statut, flux de travail, runbooks et SLO — ont un onglet **Propriétaires**.

Les propriétaires jouent deux rôles :

1. **Notification.** Les propriétaires sont ceux que OneUptime prévient quand il arrive quelque chose à la ressource — un moniteur tombe, un incident est créé, un SLO commence à consommer son budget d'erreur.
2. **Accès, si vous le demandez.** La propriété est ce sur quoi se résout la portée d'autorisation `Owned` (Possédées). Un utilisateur correspond s'il est personnellement propriétaire, ou si l'une de ses équipes l'est.

La propriété seule n'accorde rien. Être propriétaire d'un moniteur ne permet pas de le modifier si aucune de vos équipes ne détient également une autorisation sur les moniteurs. La propriété restreint l'accès ; elle ne l'élargit jamais.

Les propriétaires d'une ressource se lisent à travers la ressource. Les propriétaires d'un moniteur ou de toute autre ressource ne sont listés, lus, ajoutés et retirés que par quelqu'un qui peut lire cette ressource, et une autorisation portant sur les seuls propriétaires n'atteint les propriétaires d'aucune ressource que vous ne pouvez pas lire. L'ajout et le retrait de propriétaires suivent aussi la portée de l'autorisation qui les permet : avec la portée `Owned`, elle n'atteint que les ressources dont vous ou l'une de vos équipes êtes déjà propriétaires, quel que soit le nombre d'autres ressources que vous pouvez lire ; pouvoir lire un moniteur ne vous permet donc pas de vous en faire le propriétaire. Un propriétaire est ajouté ou retiré, jamais déplacé vers une autre ressource.

### Propriétaires d'équipes

Une équipe a elle aussi des propriétaires : les personnes et les équipes qui s'en occupent. Ils apparaissent sur la page de l'équipe et dans la liste des équipes, et s'ajoutent et se retirent avec **Edit Team**. Les équipes **Owners** et **Admin**, fournies avec chaque projet, n'en ont aucun. Pour ajouter ou retirer des propriétaires de plusieurs équipes à la fois, sélectionnez-les dans la liste des équipes et choisissez **Ajouter un propriétaire** ou **Retirer un propriétaire** sous **Actions groupées** ; les équipes **Owners** et **Admin** sont ignorées.

Six autorisations d'équipe peuvent être limitées à la portée Possédées : **Create Team**, **Edit Team**, **Delete Team**, **Invite New Members**, **Remove Team Members** et **Edit Team Permissions**. Avec la portée Possédées, chacune n'atteint que les équipes qui vous appartiennent, ou qui appartiennent à l'équipe à qui elle est donnée, avec leurs membres, autorisations, rôles personnalisés et paramètres de conformité. Quiconque crée une équipe avec **Create Team** en portée Possédées en devient le premier propriétaire. La lecture des équipes n'est jamais restreinte : une équipe se choisit partout comme propriétaire, comme intervenant d'astreinte et comme destinataire, donc tous ceux qui peuvent lire les équipes voient chaque équipe, qui en fait partie et ce qu'elle peut faire.

Il y a deux façons de laisser les personnes s'occuper de leurs propres équipes. Faites d'une équipe sa propre propriétaire et donnez-lui **Invite New Members** et **Remove Team Members** en portée Possédées : ses membres y invitent alors des personnes et les en retirent. Ou ajoutez des personnes comme propriétaires de leurs équipes et donnez à l'équipe **Members** ces deux mêmes autorisations en portée Possédées : chaque personne s'occupe alors des équipes qui lui appartiennent. Inviter quelqu'un lui transmet les autorisations de l'équipe, et vous ne pouvez transmettre que des autorisations que vous détenez : un membre d'une équipe en détient les autorisations par elle, il peut donc y inviter des personnes, sauf si un blocage lui retire une partie de ces autorisations.

**Edit Team Permissions** en portée Possédées ne donne des autorisations et des rôles personnalisés qu'aux équipes qu'elle atteint, et ne les retire que là ; comme partout, vous ne pouvez donner que ce que vous détenez vous-même et qu'aucun blocage ne vous retire. Elle ne modifie jamais un rôle personnalisé lui-même : un rôle personnalisé peut être donné à n'importe quelle équipe, donc le modifier demande **Edit Team Permissions** pour tout le projet.

## Étiquettes

Les étiquettes sont des marqueurs valables dans tout le projet que vous attachez aux ressources. Elles servent à deux choses : filtrer et regrouper dans le tableau de bord, et restreindre les autorisations comme décrit plus haut.

Une restriction par étiquettes est satisfaite si la ressource porte **au moins une** des étiquettes de l'autorisation. Une ressource sans aucune étiquette ne satisfait aucune autorisation restreinte par étiquettes.

Un enregistrement sans étiquettes propres, comme la note d'un incident, une annonce de page de statut ou un insight IA sur un service ou un hôte, porte les étiquettes des enregistrements auxquels il appartient ou dont il parle. Une autorisation restreinte par étiquettes l'atteint quand l'un de ces enregistrements porte l'une de ses étiquettes, et un blocage avec étiquettes l'écarte quand l'un d'eux porte une étiquette bloquée, pour la lecture, la modification et la suppression. Un enregistrement qui ne concerne aucun d'eux, comme un insight IA sur le projet dans son ensemble, appartient au projet : une restriction par étiquettes ne le restreint pas, et un blocage avec étiquettes ne l'écarte pas. Les étiquettes d'une page de statut supprimée restent attachées à ses annonces : un blocage avec l'une de ces étiquettes les écarte toujours, même après leur ajout à d'autres pages. Un insight IA qui ne dit pas ce qu'il concerne n'est lu que par ceux qui peuvent lire tous les insights.

Où le trouver : **Paramètres du projet > Basique > Étiquettes**. La couleur d'une nouvelle étiquette est déjà choisie quand son formulaire s'ouvre, une couleur que les étiquettes de la page n'utilisent pas encore ; choisissez-en une autre si vous le souhaitez. Sur OneUptime Cloud, créer et modifier des étiquettes demande l'offre Growth.

## Télémétrie

Les logs, les traces, les métriques, les exceptions, les profils et les relectures de session appartiennent à la ressource qui les a envoyés : un service, un hôte, un cluster Kubernetes, un moniteur, une application RUM, etc. Une autorisation de télémétrie lit aussi loin que porte sa portée :

- **Toutes les ressources** lit la télémétrie de toutes les ressources du projet.
- **Possédées** lit la télémétrie des ressources que vous ou l'une de vos équipes possédez, ainsi que la télémétrie qui ne nomme aucune ressource.
- **Étiquettes** lit la télémétrie des ressources portant l'une des étiquettes de l'autorisation.

Un blocage avec étiquettes sur une autorisation de télémétrie écarte la télémétrie des ressources portant ces étiquettes, quoi que vous déteniez par ailleurs. Cela vaut partout où la télémétrie est lue : les explorateurs et leurs graphiques, filtres et listes d'attributs, les exports, les relectures de session et ce que l'assistant IA lit pour vous. Cela vaut aussi après la suppression d'une ressource, tant que sa télémétrie est conservée. Possédées et Étiquettes ne lisent plus la télémétrie d'une ressource supprimée. La liste des noms de métriques montre les métriques que remonte un service que vous pouvez lire, et celles qu'aucun service ne remonte, comme les métriques des hôtes et des clusters. Si vous pouvez aussi lire la télémétrie d'autres types de ressources, comme des hôtes ou des clusters, elle montre tous les noms de métriques.

La suppression de télémétrie s'en tient aux mêmes ressources : une suppression atteint les lignes des ressources qu'atteignent à la fois votre autorisation de lire le signal et votre autorisation de le supprimer, moins celles qu'un blocage avec étiquettes sur l'une ou l'autre retire, et elle se fait dans un seul projet à la fois.

Les logs de moniteur, l'historique des SLO, les flux réseau et les allocations de coûts Kubernetes se lisent de la même façon, à travers le moniteur, le SLO, l'appareil réseau ou le cluster auquel ils appartiennent : Possédées et Étiquettes atteignent les lignes des enregistrements que vous pouvez lire, et un blocage avec étiquettes écarte les lignes des enregistrements qui portent ces étiquettes. Le journal d'audit et les indicateurs de renseignement sur les menaces se lisent sur tout le projet par quiconque peut les lire.

## Clés d'API

Les clés d'API reçoivent leurs autorisations directement, sur la clé elle-même, ou par les rôles personnalisés qu'on leur donne — elles n'appartiennent à aucune équipe et ne sont pas affectées par les appartenances.

- Attribuez les mêmes autorisations granulaires, rôles et rôles personnalisés que vous donneriez à une équipe.
- Les clés prennent en charge les **autorisations bloquées** et les **restrictions par étiquettes**, comme les équipes.
- Les clés ne prennent **pas** en charge la portée Possédées. La propriété se résout par rapport à un utilisateur, et une clé n'est pas un utilisateur : accordez donc aux clés l'accès dont elles ont besoin de manière explicite. Une autorisation d'un rôle personnalisé avec la portée Possédées ne donne rien à une clé.

**Créer une clé** demande un nom et son **Accès** :

| Accès | Ce que peut faire la clé |
| --- | --- |
| Administrateur du projet | Créer, modifier et supprimer tout ce qui se trouve dans le projet, ses paramètres compris. Pas la facturation, ni la suppression du projet. |
| Membre du projet | Créer, modifier et supprimer les moniteurs, les incidents, les pages de statut et les autres ressources du projet, comme le peut un membre du projet. |
| Lecteur | Tout lire dans le projet, et ne rien modifier. |
| Un rôle personnalisé | Tout ce que le rôle permet, sauf ce qu'il limite aux ressources que quelqu'un possède. Listé quand votre projet en a un que vous pourriez donner. |
| Choisir les autorisations plus tard | Rien pour l'instant. Sélectionné au départ. |

:::steps
1. Ouvrez **Paramètres du projet > Avancé > Clés API** et cliquez sur **Créer : Clé API**. Sur OneUptime Cloud, les clés d'API demandent l'offre Growth.
2. Saisissez le **Nom** de la clé et choisissez son **Accès**. La description et la date d'expiration se trouvent sous **Plus de champs** ; une clé expire un an après le jour de sa création, sauf si vous choisissez une autre date, et la section repliée l'indique.
3. Créez la clé. OneUptime ne l'affiche qu'une seule fois, dans une boîte de dialogue : copiez-la là. Ensuite, sa page s'ouvre.
:::

Le rôle que vous choisissez devient la première autorisation de la clé dès que la clé existe, exactement comme si vous l'aviez ajouté sur la page de la clé. Seuls les rôles que vous détenez vous-même vous sont proposés — une clé ne peut jamais recevoir plus que ce que détient la personne qui la donne — et une personne qui peut créer des clés sans pouvoir changer ce qu'elles peuvent faire n'est pas interrogée.

Sur la page d'une clé, **Rôles personnalisés**, sous **Plus de paramètres**, liste les rôles personnalisés de la clé dès que votre projet en a un, et **Ajouter un rôle personnalisé** lui en donne un autre. **Ajouter un rôle** ajoute un rôle de la même liste que celle que propose l'onglet Autorisations d'une équipe, et **Ajouter une permission** (dans le menu **⋯** de la carte) ajoute une autorisation granulaire. **Bloquer les autorisations** se trouve sous **Plus de paramètres**, en bas de la page, dont l'en-tête replié indique combien la clé en a.

> [!TIP]
> Donnez à chaque intégration sa propre clé, avec le jeu d'autorisations le plus étroit qui fonctionne, afin de pouvoir en révoquer une sans perturber les autres.

## Comment OneUptime décide si une requête est autorisée

Pour un utilisateur connecté, dans l'ordre :

```mermaid title="Comment une requête est décidée"
flowchart TB
    Request["Une requête"]
    Teams["Vos équipes dans ce projet<br/>(invitations acceptées seulement)"]
    Block{"Un blocage sans étiquette<br/>sur cette opération ?"}
    Allow{"Une autorisation<br/>qui la permet ?"}
    Scope["Restreindre à sa portée :<br/>Toutes, Possédées ou Étiquettes"]
    LabelBlocks["Écarter les enregistrements<br/>qu'un blocage avec étiquettes retire"]
    Read["Limiter modifications et suppressions<br/>à ce que vous pouvez lire"]
    Refused["Refusée"]
    Allowed["Autorisée, sur les<br/>enregistrements restants"]
    Request --> Teams --> Block
    Block -->|"oui"| Refused
    Block -->|"non"| Allow
    Allow -->|"non"| Refused
    Allow -->|"oui"| Scope --> LabelBlocks --> Read --> Allowed
```

1. Trouver les équipes auxquelles l'utilisateur appartient dans ce projet, en ne comptant que les invitations acceptées. Une requête n'atteint que les enregistrements de ce projet : un enregistrement d'un autre projet, désigné par son identifiant ou dans un filtre, est traité comme s'il n'existait pas.
2. Rassembler toutes les lignes d'autorisation de ces équipes — accordées et bloquées, chacune avec ses étiquettes et sa portée.
3. Vérifier d'abord la liste des blocages. Un blocage sans étiquette sur n'importe quelle autorisation que la table cible accepte pour cette opération rejette la requête immédiatement, quelle que soit l'équipe qui le porte.
4. Vérifier la liste des autorisations accordées. La requête a besoin d'au moins une autorisation que la table cible accepte pour cette opération. Pour une ressource opérationnelle — un moniteur, un incident, un tableau de bord, etc. — l'autorisation **All Operational Resources** correspondante (Create, Read, Edit ou Delete) compte aussi, sauf si elle est elle-même bloquée.
5. Appliquer la portée. Les attributions en portée Possédées restreignent la requête aux ressources possédées ; celles par étiquettes la restreignent aux étiquettes correspondantes. Si une autre attribution pour la même opération est plus large, c'est la plus large qui l'emporte. Une attribution en portée Possédées et une attribution par étiquettes pour la même opération, sur deux équipes par exemple, atteignent leurs ressources ensemble : les ressources qui portent l'une des étiquettes et celles que vous ou l'équipe de l'attribution Possédées possédez. Un enregistrement sans étiquettes propres, comme une note d'incident, correspond à une attribution par étiquettes quand l'un des enregistrements auxquels il appartient porte l'une de ses étiquettes. Les enregistrements lus à travers un tel enregistrement le suivent : les notes d'un dossier de sécurité sont atteintes quand l'incident que nomme le dossier porte l'une des étiquettes de l'attribution. Une autorisation **All Operational Resources** restreinte à des étiquettes restreint de la même façon : elle atteint les ressources opérationnelles qui portent l'une de ses étiquettes, comme le ferait l'autorisation propre de la ressource restreinte à ces étiquettes. Une création est restreinte de la même façon : une autorisation de créer des pages de statut restreinte à des étiquettes ne crée que des pages de statut qui portent l'une de ses étiquettes, et une autorisation de créer des notes d'incident restreinte à des étiquettes n'ajoute des notes qu'aux incidents qui en portent une, sauf si une autre autorisation pour la création atteint tout le projet ; une création hors de leur portée est refusée avec un message qui nomme les étiquettes permises. Une autorisation de créer en portée Possédées ne crée une ressource ayant ses propres propriétaires, comme un moniteur ou une page de statut, que pour une personne, qui en devient propriétaire, et une note que sur un incident dont vous ou l'une de vos équipes êtes propriétaires. Une modification des étiquettes que porte un enregistrement est restreinte de la même façon : avec une autorisation de le modifier restreinte à des étiquettes, l'enregistrement garde au moins l'une d'elles, sauf si une autre autorisation de le modifier atteint tout le projet, et une modification qui retire la dernière est refusée avec un message qui nomme les étiquettes autorisées. Quand votre autorisation de créer un type d'enregistrement n'atteint que ce qui vous appartient, vous devenez propriétaire de ce que vous créez avant que quoi que ce soit d'autre ne lui arrive, et si vous ne pouvez pas l'être, la création est refusée sans rien laisser derrière elle. Un incident, une alerte ou un épisode privé est restreint davantage : seules les autorisations des équipes qui en sont propriétaires l'atteignent, en plus de toutes celles d'une personne désignée comme son propriétaire. Voir [Incidents, alertes et épisodes privés](/docs/permissions/index#incidents-alertes-et-épisodes-privés).
6. Appliquer les blocages par étiquettes. Un blocage avec étiquettes rejette la requête si la ressource cible en porte une. Un blocage avec étiquettes sur une autorisation **All Operational Resources** retire les ressources qui portent ces étiquettes de ce que cette autorisation accorde. Quand un enregistrement n'a pas d'étiquettes propres, comme une note d'incident ou une annonce de page de statut, un blocage avec étiquettes l'écarte des lectures, des modifications et des suppressions si un enregistrement auquel il appartient porte l'une de ces étiquettes. Une liste d'enregistrements de tous vos projets à la fois, comme les incidents de votre page d'accueil, restreint les enregistrements de chaque projet selon vos blocages et vos attributions dans ce projet. Un blocage avec étiquettes sur une autorisation de créer refuse un nouvel enregistrement qui porte l'une de ses étiquettes ou, s'il n'a pas d'étiquettes propres, qui appartient à un enregistrement qui en porte une. Un blocage avec étiquettes sur une autorisation de modifier vous empêche de donner à un enregistrement l'une de ses étiquettes ou, s'il n'a pas d'étiquettes propres, de le faire pointer vers un enregistrement qui en porte une.
7. Limiter les modifications et les suppressions à ce que vous pouvez lire. Une modification ou une suppression est restreinte par vos autorisations de lecture autant que par l'autorisation de modifier : un enregistrement que vous ne pouvez pas lire — hors de vos étiquettes ou de vos propriétaires, ou portant une étiquette qu'un blocage de la lecture retire — n'est pas un enregistrement que vous pouvez modifier ou supprimer, et un blocage sans étiquette sur la lecture d'un type d'enregistrement retire aussi sa modification et sa suppression. Un enregistrement lu à travers un autre, comme une note d'incident ou une annonce de page de statut, n'est atteint qu'à travers un enregistrement que vous pouvez lire : sans autorisation de lire les incidents, une autorisation sur les notes n'atteint aucune note, un blocage avec étiquettes sur la lecture des incidents écarte les notes des incidents qui les portent, et quand votre autorisation de lire les incidents est en portée Possédées, une autorisation sur les notes n'atteint que les notes des incidents dont vous ou l'une de vos équipes êtes propriétaires. Un tel enregistrement n'est aussi créé que sous un enregistrement que vous pouvez lire : une note seulement sur un incident que vous pouvez lire, et une annonce seulement sur des pages de statut que vous pouvez lire, chacune d'elles ; en désigner un que vous ne pouvez pas lire est refusé comme s'il n'existait pas. Avec une autorisation en portée Possédées, une annonce n'est mise que sur des pages de statut dont vous ou l'une de vos équipes êtes propriétaires, chacune d'elles. Avec une telle autorisation, un lien entre deux équipements réseau ou deux sites doit avoir au moins une extrémité dont vous ou l'une de vos équipes êtes propriétaires. Une modification suit la même règle : un enregistrement déplacé sous un autre, comme une annonce mise sur une autre page de statut, ne va que sous un enregistrement que vous pouvez lire, et ce sous quoi il se trouve déjà reste tel quel. Les enregistrements qu'une création ou une modification énumère, comme les moniteurs d'un incident ou les services d'une alerte, s'en tiennent à votre autorisation de les lire quand vous en avez une, et dans tous les cas à un blocage avec étiquettes sur leur lecture : un enregistrement hors de leur portée est refusé comme s'il n'existait pas, tandis qu'un enregistrement déjà énuméré reste. L'unique enregistrement qu'une création ou une modification nomme dans un champ à part, comme le moniteur d'une alerte ou le moniteur qu'affiche une page de statut, suit la même règle, tout comme les enregistrements qu'un modèle remplit, comme les moniteurs et les pages de statut qu'un modèle d'incident ajoute à un incident déclaré à partir de lui ; les sondes globales et les agents d'IA de OneUptime restent ouverts à tous les projets. Une modification ou une suppression d'un enregistrement désigné par son identifiant qui n'atteint rien reçoit la même réponse que si l'enregistrement n'existait pas (`404`) quand vous ne pouvez pas le lire, et est refusée quand vous pouvez le lire sans pouvoir le modifier. Une lecture d'un enregistrement par son identifiant répond `404` de la même façon quand l'enregistrement n'existe pas ou que vous ne pouvez pas le lire.

Chaque champ d'un enregistrement se lit avec l'autorisation de lecture de l'enregistrement lui-même : une autorisation portant sur un autre type d'enregistrement ne l'ouvre jamais. Certains champs sont volontairement plus restreints. Les secrets ne sont lus que par les personnes qui peuvent modifier ou administrer l'enregistrement auquel ils appartiennent, comme les clés de requêtes entrantes et d'e-mails entrants d'un moniteur et la clé de son agent serveur, ou les clés de webhook et d'e-mail entrant d'un flux de travail. Regarder l'enregistrement d'une relecture de session demande **Watch Session Replays**, pas seulement **List Session Replays**. La télémétrie se lit signal par signal : **Read Logs** lit les logs, **Read Traces** lit les traces et **Read Metrics** lit les métriques, graphiques de métriques compris.

Les champs suivent la même règle. Un blocage sans étiquette sur l'autorisation d'un champ retire ce champ, et pour une ressource opérationnelle l'autorisation **All Operational Resources** correspondante ouvre chaque champ que peut ouvrir toute personne autorisée à lire ou modifier l'enregistrement — mais pas un champ volontairement plus restreint, comme une clé secrète.

Un paramètre qui contient des identifiants n'est désigné que par quelqu'un qui peut le lire. Une création ou une modification ne désigne un serveur SMTP, un fournisseur d'appels et de SMS, des identifiants SNMP, une connexion d'appel vidéo, une clé d'API ou un serveur MCP externe — comme le serveur SMTP par lequel une page de statut envoie ses e-mails — que si vous pouvez lire ce type de paramètre ; celui que vous ne pouvez pas lire est refusé comme s'il n'existait pas, tandis qu'un enregistrement garde celui qu'il désigne déjà. Chercher des numéros à acheter auprès d'un fournisseur d'appels et de SMS, ou lister les numéros qu'il possède, demande la même lecture. Une étape de flux de travail agit comme un Administrateur du projet, mais on ne lui prête jamais la lecture d'un paramètre qui contient des identifiants : elle n'en désigne aucun ; une personne qui peut les lire doit s'en charger.

La même règle décide de tout ce qui demande si vous détenez une autorisation : les actions qui ne sont pas une simple lecture ou écriture — ajouter du crédit SMS, appels ou IA, payer une facture, tester une règle de notification — et les boutons qu'affiche OneUptime. Un bouton que vous ne pouvez pas utiliser s'affiche verrouillé et dit pourquoi ; quand un blocage sur l'une de vos équipes en est la raison, il nomme l'autorisation bloquée.

Les mises à jour en direct suivent la même règle. Quand un enregistrement est créé, modifié ou supprimé, OneUptime prévient les pages ouvertes des personnes qui peuvent lire cet enregistrement, et de personne d'autre. Ce qui limite ce que vous pouvez lire limite aussi vos mises à jour en direct : étiquettes, propriétaires, un blocage avec étiquettes, un incident privé ou la conversation IA de quelqu'un d'autre. Quand un changement vous retire l'accès à un enregistrement, par exemple en le rendant privé, vos pages ouvertes sont aussi prévenues, afin qu'elles cessent de l'afficher. Un changement de vos autorisations, un blocage ou la perte des droits d'administrateur principal atteint vos pages ouvertes immédiatement.

Les mises à jour en direct prennent aussi fin avec la connexion qui les a ouvertes. Se déconnecter, changer de mot de passe ou être bloqué arrête immédiatement les mises à jour en direct de vos pages ouvertes. Une page ouverte renouvelle sa connexion toutes les 15 minutes et reprend ses mises à jour en direct ; quand la connexion ne peut pas être renouvelée, elle vous emmène vers la page de connexion. Un projet qui exige le SSO n'envoie des mises à jour en direct qu'aux pages connectées avec le SSO, comme pour tout le reste.

Tout utilisateur connecté détient en plus un petit ensemble d'autorisations automatiques couvrant par exemple la lecture de son propre profil et de ses propres règles de notification. Ce ne sont pas des autorisations d'administration et elles ne donnent accès aux données de personne d'autre.

Les autorisations résolues sont mises en cache par utilisateur et par projet, et rafraîchies quand l'appartenance aux équipes ou les autorisations d'équipe changent. Si vous modifiez des autorisations et qu'un utilisateur ne voit pas le changement immédiatement, demandez-lui de recharger.

### Incidents, alertes et épisodes privés

Un incident, une alerte ou un épisode marqué comme privé n'est visible que par ses propriétaires — les personnes désignées comme ses propriétaires et les membres de ses équipes propriétaires qui ont accepté leur invitation — et par les Propriétaires du projet et les Administrateurs du projet.

Un tel enregistrement n'est modifié qu'avec les autorisations des équipes qui en sont propriétaires et des personnes désignées comme ses propriétaires. Une personne désignée comme propriétaire agit sur lui avec toutes les autorisations qu'elle détient. Toute autre personne n'agit sur lui qu'avec les autorisations de ses équipes qui en sont propriétaires, chacune avec sa propre portée et ses étiquettes : l'autorisation d'une autre équipe n'atteint aucun enregistrement privé dont cette équipe n'est pas propriétaire. Cela vaut pour tout ce qui est fait à l'enregistrement et à ce qui lui appartient — le modifier, changer son état, ses notes, propriétaires, rôles, étiquettes, alertes liées, membres d'épisode et appels, et le supprimer — depuis le tableau de bord, l'API, les actions groupées, Slack, Microsoft Teams ou OneUptime AI. Les Propriétaires du projet et les Administrateurs du projet modifient tous les enregistrements privés, et une clé d'API ne le fait qu'avec `ProjectOwner` ou `ProjectAdmin`.

| Quelqu'un dans l'équipe 1 et l'équipe 2 | Un incident privé de l'équipe 2 | Un incident public de l'équipe 2 |
| --- | --- | --- |
| L'équipe 1 a `ProjectMember`, l'équipe 2 a `Viewer` | Le consulte et ne modifie rien | Le modifie via l'équipe 1 |
| L'équipe 1 a `IncidentMember` en portée Possédées, l'équipe 2 a `Viewer` | Le consulte et ne modifie rien | Le consulte et ne modifie rien |
| L'équipe 2 a aussi `IncidentMember` | Le modifie via l'équipe 2 | Le modifie via l'une ou l'autre équipe |

Une équipe propriétaire d'enregistrements privés mais sans aucune autorisation, qui sert seulement à regrouper des personnes, permet à ses membres de les voir, mais de n'en modifier aucun. Sur la page d'un enregistrement privé, une modification que les équipes propriétaires de la personne ne peuvent pas faire est verrouillée et dit pourquoi. Pour la lui permettre, donnez l'autorisation à une équipe propriétaire, faites d'une équipe qui détient l'autorisation une propriétaire, ou faites de la personne une propriétaire.

Ce qui est fait au sujet d'un enregistrement privé suit la même règle : alerter quelqu'un à son sujet (**Exécuter la politique d'astreinte**, **Alerter maintenant** et les alertes depuis Slack, Microsoft Teams, Mattermost ou OneUptime AI), lancer un runbook pour lui ou faire avancer cette exécution, et approuver, tester à blanc ou écarter une correction que OneUptime AI a proposée pour lui. Chaque action demande sa propre autorisation, comme déclencher des politiques d'astreinte ou lancer des exécutions de runbooks, et sur un enregistrement privé seules les équipes qui le possèdent la prêtent, en plus des personnes nommées comme ses propriétaires. Toute autre personne est refusée avec la raison, et rien n'est alerté, exécuté ni modifié.

Ce qui est fait et envoyé au sujet d'un enregistrement privé n'est lu que par ceux qui peuvent lire l'enregistrement : ses exécutions de politiques d'astreinte, ses exécutions de runbooks, les corrections proposées pour lui, et les journaux des e-mails, SMS, appels, notifications push, messages de discussion, webhooks et requêtes d'IA que OneUptime a envoyés à son sujet. Les personnes alertées à son sujet voient toujours leur alerte.

Supprimer un enregistrement privé supprime tout cela avec lui, quelle que soit la façon dont il est supprimé : un par un ou plusieurs à la fois, depuis le tableau de bord, l'API, Terraform ou MCP, par la rétention des enregistrements résolus ou avec son projet. Les exécutions de runbooks et les corrections sont supprimées avec l'incident ou l'alerte auxquels elles sont liées, privés ou non.

Les commandes qu'un Runner a exécutées pour une exécution de runbook ou une correction, avec ce qu'elles ont affiché, ne sont lues que par ceux qui peuvent lire l'exécution ou la correction. Elles sont supprimées avec l'exécution. Les commandes d'une correction supprimée restent, comme trace de ce qui a été exécuté sur votre infrastructure, et seuls les Propriétaires du projet et les Administrateurs du projet les lisent. Les commandes que OneUptime AI a exécutées pour son propre travail suivent ce travail. Celles d'un chat, dans Demander à l'IA ou dans la conversation IA d'un incident ou d'une alerte, ne sont lues que par la personne qui a posé la question, pas par les Propriétaires du projet ni les Administrateurs du projet, et par personne une fois le chat supprimé. Celles d'une investigation sont lues par ceux qui peuvent lire l'incident ou l'alerte qu'elle a examiné et, une fois cet enregistrement supprimé, uniquement par les Propriétaires du projet et les Administrateurs du projet. Une clé d'API ne lit les commandes d'aucun chat.

Le travail de OneUptime AI dans votre code suit aussi un incident ou une alerte privés. Les tâches de Code lancées depuis son investigation ou depuis l'une de ses corrections, leurs réponses et les pull requests qu'elles ont ouvertes ne sont lues que par ceux qui peuvent lire l'enregistrement, dans les listes, filtres, recherches et décomptes de Code comme sur la page d'une tâche, et, une fois l'enregistrement supprimé, uniquement par les Propriétaires du projet et les Administrateurs du projet. Ouvrir une pull request depuis un enregistrement privé, avec **Ouvrir une pull request de correction**, avec **Ouvrir une pull request vers le code** sous l'une de ses corrections ou pour l'une des actions à mener de son post-mortem, demande ce que demande l'approbation de ses corrections, par les équipes qui le possèdent, en plus des personnes nommées comme ses propriétaires. Toute autre personne est refusée avec la raison, et sur la page de l'enregistrement ces boutons sont verrouillés et disent pourquoi. Toute personne ayant accès au dépôt lit la pull request : celle d'un enregistrement privé dit donc ce que fait la modification et rien de l'enregistrement, ni son titre ni l'analyse de l'investigation. Un Runner antérieur à ce changement ne reçoit pas une telle correction, et la tâche échoue en disant de mettre à jour le Runner.

Le travail qui ne fait que contenir un incident ou une alerte privés les suit aussi : une tâche de Code demandée avec l'enregistrement comme contexte ou à laquelle une réponse l'a ajouté, la tâche d'une action à mener d'un postmortem et une pull request que OneUptime AI a ouverte depuis la conversation IA de l'enregistrement ou depuis Demander à l'IA à son sujet. Chacun n'est lu que par ceux qui peuvent lire tous les enregistrements qu'il contient et, une fois l'un d'eux supprimé, uniquement par les Propriétaires du projet et les Administrateurs du projet. La demande pour l'action à mener d'un incident privé ne nomme l'incident que par son numéro et demande à OneUptime AI de le laisser hors de la pull request.

Ce que OneUptime AI a gardé, ou ce à quoi une réponse a ajouté plus tard un enregistrement privé, suit l'enregistrement tel qu'il est maintenant :

- La revue de production d'une pull request ne montre, ne compte et ne nomme que les incidents que vous pouvez lire maintenant. Les points de OneUptime AI sur les autres sont omis. Le commentaire déjà publié sur la pull request reste tel qu'il était.
- Une pull request que OneUptime AI ouvre depuis un chat contient aussi les incidents et les alertes que le chat a ouverts un par un, et ceux d'une liste dont la pull request cite le titre.
- La correction d'une exception, la pull request de correction d'une investigation, la correction de performance d'une trace, la pull request vers le code d'une correction et la correction en cours d'un insight IA ou d'une fonction dans Profils indiquent qu'une tâche est masquée lorsqu'elle contient un incident ou une alerte privés que vous ne pouvez pas ouvrir. Elles n'affichent ni sa progression ni sa pull request.

Un enregistrement qui nomme un enregistrement privé sans en faire partie, comme un problème Data Security, un dossier de sécurité, une soumission de formulaire, un enregistrement de session, ou une alerte ou un incident publics dans un épisode privé, est lu comme avant. Seuls ceux qui peuvent lire l'enregistrement privé y voient son titre et ses autres champs : pour tous les autres, un filtre sur ces champs ne le trouve pas, et une liste qui le nomme ne peut pas être triée selon eux.

Les flux de travail n'agissent pas sur les enregistrements privés. Les étapes d'un flux de travail agissent en tant qu'Administrateur du projet, mais ne reçoivent jamais sa vue sur les incidents, alertes et épisodes privés : elles n'en trouvent aucun, n'en modifient aucun et ne leur ajoutent rien, et un flux de travail ne démarre ni sur l'un d'eux ni sur ce qui lui appartient. Voir [Ce que les étapes d'un flux de travail peuvent faire](/docs/workflows/configuration#ce-que-les-étapes-dun-flux-de-travail-peuvent-faire).

### Règles appartenant à des équipes

Une règle d'astreinte d'incident ou d'alerte, une règle d'astreinte d'épisode, une règle de propriétaires d'incident et une règle de notification Slack ou Microsoft Teams peuvent appartenir à des équipes. Une règle qui n'appartient à aucune équipe appartient au projet : tous ceux dont les autorisations permettent de modifier les règles de ce type la modifient. Une règle qui appartient à des équipes n'est modifiée et supprimée qu'avec les autorisations des équipes auxquelles elle appartient, et par les Propriétaires du projet et les Administrateurs du projet. Tous ceux qui peuvent lire les règles la lisent toujours et voient à quelles équipes elle appartient.

Choisissez les équipes dans le formulaire de la règle, dans **Équipes responsables** sous **Plus de champs**. Les choisir demande l'autorisation sur les équipes du type de règle, par exemple `CreateIncidentOnCallRuleOwningTeam`, que détiennent les Propriétaires du projet et les Administrateurs du projet. Ajouter ou retirer des équipes à une règle modifie la règle : une fois qu'une règle appartient à des équipes, seules ces équipes et les Propriétaires du projet et Administrateurs du projet changent à qui elle appartient. Dans une liste de règles, une règle qui n'appartient qu'à d'autres équipes est en lecture seule pour vous : ses actions de modification et de suppression sont verrouillées et nomment les équipes auxquelles elle appartient.

L'autorisation de chaque équipe atteint les règles qui appartiennent à cette équipe. Une personne membre de deux équipes, l'une autorisée à modifier les règles d'astreinte et l'autre seulement à les lire, modifie toutes les règles qui n'appartiennent à aucune équipe et celles de la première équipe, et ne fait que lire celles qui n'appartiennent qu'à la seconde. Une clé d'API ne modifie une règle qui appartient à des équipes qu'avec `ProjectOwner` ou `ProjectAdmin` ; une étape de flux de travail agit en Administrateur du projet. Par l'API et Terraform, les équipes responsables d'une règle sont des enregistrements à part entière, par exemple `oneuptime_incident_on_call_rule_owning_team`.

## Recettes

**Une équipe qui observe seulement.** Créez l'équipe avec **Lecteur** sous **Accès**. Pour certains domaines seulement, choisissez **Choisir les autorisations plus tard** et ajoutez les rôles `*Viewer` par domaine qu'elle doit voir.

**Des ingénieurs d'astreinte qui gèrent leurs propres services.** Donnez à l'équipe `MonitorAdmin`, `IncidentMember` et `OnCallMember` en portée **Possédées**, puis ajoutez l'équipe comme propriétaire des moniteurs, des politiques d'astreinte et des plannings qu'elle exploite. Ce que ses membres créent avec ces autorisations leur appartient déjà.

**Des prestataires tenus à l'écart de la production.** Donnez à l'équipe les rôles nécessaires en portée **Toutes**, puis ajoutez une **autorisation bloquée** (sous **Plus de paramètres** sur la page Autorisations de l'équipe) pour les capacités sensibles, restreinte à l'étiquette `Production`.

**Un pipeline CI qui ne fait que signaler des déploiements.** Créez une clé d'API avec **Choisir les autorisations plus tard**, puis ajoutez sur sa page uniquement les autorisations granulaires nécessaires — aucun rôle.

**Quelqu'un qui ne doit ni modifier la facturation ni voir les factures.** Donnez-lui `ProjectMember`, pas `ProjectAdmin` : un Administrateur du projet ne peut pas changer l'offre, les moyens de paiement ni les soldes, mais il lit et télécharge les factures. Pour qu'une personne lise les pages de facturation sans rien modifier, donnez-lui `BillingViewer`.

Quand l'accès n'est pas celui que vous attendez :

:::details Quelqu'un ne peut pas voir ou modifier ce qu'il devrait
Vérifiez qu'il a accepté l'invitation : un membre d'équipe en attente n'a aucune autorisation. Ouvrez ensuite chacune de ses équipes : un blocage sans étiquette sur n'importe quelle équipe retire la capacité, et une portée **Possédées** ou par étiquettes n'atteint que les ressources possédées ou étiquetées. Un bouton verrouillé nomme l'autorisation qu'il demande, ou le blocage qui le refuse. Sur un incident, une alerte ou un épisode privé, seules comptent les autorisations des équipes qui en sont propriétaires et celles des personnes désignées comme ses propriétaires : voir [Incidents, alertes et épisodes privés](/docs/permissions/index#incidents-alertes-et-épisodes-privés).
:::

:::details Quelqu'un peut faire plus que prévu
Son accès est l'union de toutes les équipes dont il fait partie : cherchez donc une autorisation accordée dans chaque équipe, y compris **Admin** et **Owners**. Pour retirer une capacité quoi que ses équipes accordent, ajoutez une autorisation bloquée sur l'une de ses équipes.
:::

## Étapes suivantes

:::cards
- [Référence des autorisations](/docs/permissions/reference): Chaque rôle et chaque autorisation granulaire, générés depuis le code source de OneUptime.
- [SSO](/docs/identity/sso): Laissez les personnes se connecter avec votre fournisseur d'identité.
- [SCIM](/docs/identity/scim): Créez les utilisateurs et les appartenances aux équipes depuis votre fournisseur d'identité.
- [Référence de l'API](/docs/api-reference/api-reference): Appelez l'API avec une clé d'API et ses autorisations.
:::
