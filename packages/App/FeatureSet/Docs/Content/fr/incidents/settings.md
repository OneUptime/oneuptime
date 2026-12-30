# Paramètres et automatisation des incidents

La configuration des incidents se trouve dans **Incidents**, pas dans **Paramètres du projet** : les états et les gravités, les modèles, les champs personnalisés, les rôles, les mesures et la numérotation, ainsi que les règles qui agissent sur chaque nouvel incident. Cette page est la référence de chacune de ces pages, et de ce qui s'exécute de lui-même dès qu'un incident est déclaré.

:::cards
- [Modèles d'incident](#modèles-dincident): Déclarez le même type d'incident, prérempli, à chaque fois.
- [Champs personnalisés](#champs-personnalisés): Vos propres champs sur chaque incident, demandés à sa déclaration.
- [Mesures](#mesures): Le délai de prise en compte, de résolution ou d'atténuation, calculé pour chaque incident.
- [Règles](#les-règles-qui-sexécutent-à-la-création-dun-incident): Propriétaires, étiquettes, alertes et épisodes, définis automatiquement.
:::

## Où se trouvent les paramètres des incidents

Ouvrez **Incidents** depuis le menu **Produits** de la barre supérieure, puis dépliez **Paramètres** en bas de son menu latéral. **Règles** et **Paramètres** démarrent tous deux repliés ; dépliez-les donc avant que les pages ci-dessous n'apparaissent. Tout ici est propre au projet : les modèles, les rôles, les champs personnalisés et les règles appartiennent à un projet et s'appliquent à chaque incident qui y est déclaré, sur des routes commençant par `/dashboard/{projectId}/incidents/settings/`.

| Page                          | Ce que vous y faites                                                                               |
| ----------------------------- | -------------------------------------------------------------------------------------------------- |
| **États et gravités** | Ajoutez, renommez, recolorez et réorganisez les états et gravités d'incident, et choisissez si les incidents déclarés manuellement démarrent acquittés. |
| **Modèles et notes** | Gérez les modèles d'incident, modèles de note, l'approbation des notes publiques, les notifications aux abonnés ainsi que les modèles et statuts de postmortem. |
| **Champs et flux de travail** | Configurez les champs personnalisés, les rôles d'incident, les mesures, le comportement des alertes liées et l'appartenance aux épisodes. |
| **Numérotation**              | Le texte devant les numéros d'incident et d'épisode, comme `INC-` dans `INC-42`, et le numéro que reçoit le suivant. |
| **Rétention des données**     | Combien de temps les incidents résolus sont conservés avant d'être supprimés. Tous sont conservés tant que vous ne choisissez pas de durée. |

Ce que OneUptime AI fait de lui-même ne se règle pas ici : il a sa propre section, **Incidents → IA**, sur des routes commençant par `/dashboard/{projectId}/incidents/ai/`. Sa page **Paramètres** active ou désactive l'examen des nouveaux incidents, leur correction automatique (désactivée jusqu'à ce que vous l'activiez) et les brouillons de post-mortem, chacun s'enregistrant dès que vous le basculez ; les règles IA qui restreignent les incidents examinés et corrigés, et avec quels dépôts de code et quelles pull requests, les règles de post-mortem qui choisissent quels incidents résolus reçoivent un brouillon et les modèles qu'il suit, ainsi que les limites facultatives dans lesquelles l'IA travaille, sont repliées sous **Plus de paramètres**, et aucune ne s'applique tant que vous ne la définissez pas. **Analyses** et **Activité** se trouvent à côté : ce que l'IA a appris de vos incidents, et tout ce qu'elle a fait. Voir [AI SRE](/docs/ai/ai-sre).

**État de l'incident** et **Gravité de l'incident** sont traités en détail dans [États et sévérités des incidents](/docs/incidents/states-and-severities) — le reste de cette page reprend à partir de **Modèles d'incident**. Les formulaires qui permettent à des personnes extérieures à votre équipe de signaler des incidents sont un produit à part entière : voir [Formulaires](/docs/forms/index). Les outils qui ouvrent des incidents d'eux-mêmes, comme [Huntress](/docs/integrations/huntress), se configurent comme des flux de travail.

Dépliez **Règles** et vous obtenez neuf pages de plus : **Règles de regroupement**, **Règles d'astreinte**, **Règles de propriétaire**, **Règles de runbook**, **Règles de confidentialité**, **Règles d'étiquettes**, **Règles SLA**, **Règles de rappel** et **Journaux d'audit** : qui a créé, modifié ou supprimé l'une de ces règles, ce qui a changé et quand, règles supprimées comprises. Les règles sont traitées plus bas.

## Modèles d'incident

Un modèle d'incident est le squelette enregistré d'un incident. Au lieu de retaper le même titre, la même liste de moniteurs et la même politique d'astreinte chaque fois que le cluster de paiement vacille, vous l'enregistrez une fois et déclarez à partir de lui. Sur OneUptime Cloud, les modèles d'incident nécessitent l'offre **Growth** ou supérieure.

:::steps
1. Allez dans **Incidents → Paramètres → Modèles et notes → Modèles d'incident** (`/dashboard/{projectId}/incidents/settings/templates`). La carte s'intitule **Modèles d'incident**.
2. Cliquez sur **Créer : Modèle d'incident**. Nommez le modèle dans **Informations du modèle**, puis remplissez l'incident qu'il déclare dans **Détails de l'incident** : un **Titre**, une **Gravité de l'incident** et une **Description**.
3. Appuyez sur **Suivant** pour parcourir les étapes facultatives — les ressources qu'il touche, ses champs personnalisés et ses politiques d'astreinte — en remplissant ce que partage chaque incident de ce type.
4. Cliquez sur **Créer : Modèle d'incident** à la dernière étape. Le modèle est désormais proposé par **Créer à partir d'un modèle** dans la liste des incidents.
:::

La création vous fait parcourir un assistant en quatre étapes, avec deux étapes de plus quand votre projet a des champs personnalisés d'incident. Seules les deux premières demandent quelque chose à quoi vous devez répondre : **Suivant** parcourt les étapes facultatives qui suivent, et **Créer : Modèle d'incident** se trouve à la dernière étape.

- **Informations du modèle** — **Nom du modèle** et **Description du modèle**. Ils nomment le modèle lui-même ; ils n'apparaissent jamais sur l'incident.
- **Détails de l'incident** — **Titre**, **Description** (Markdown) et **Gravité de l'incident**. Sous **Plus de champs**, dont l'en-tête replié nomme les trois et affiche chacun de ceux qui sont définis :
  - **État initial de l'incident** — l'état dans lequel démarrent les incidents déclarés à partir du modèle. Il démarre vide, comme dans le formulaire de déclaration, et ses options sont listées dans l'ordre des états. Laissé vide, comme le dit son texte indicatif, ils démarrent dans l'état de départ habituel : l'état de création du projet, celui dans lequel démarre chaque nouvel incident. Un modèle enregistré avec un état le garde.
  - **Propriétaires** — les personnes et les équipes propriétaires des incidents déclarés à partir du modèle. **Ajouter un propriétaire** ouvre une liste unique des deux, la même liste que la page **Propriétaires** d'un incident ; chaque choix s'affiche comme une puce que vous pouvez retirer. Un modèle existant les montre sur une carte **Propriétaires**.
  - **Étiquettes** — les étiquettes avec lesquelles démarrent les incidents déclarés à partir du modèle.
- **Ressources affectées** — comme dans le formulaire de déclaration : **Moniteurs**, puis **Changer le statut du moniteur en**, puis **Autres ressources affectées** pour les hôtes, clusters et services, avec **Limiter à ces pages de statut** sous **Plus de champs**. Un modèle demande toujours **Changer le statut du moniteur en**, qu'il y ait des moniteurs choisis ou non : ce réglage s'applique aussi aux moniteurs choisis quand un incident est déclaré à partir du modèle, où le formulaire de déclaration l'affiche dès que le premier moniteur est choisi. La carte **Ressources affectées** d'un modèle existant pose la même question, et montre le statut que choisit le modèle, ou **Les moniteurs gardent leur statut.** quand il n'en choisit aucun. **Limiter à ces pages de statut** limite les incidents déclarés à partir du modèle à certaines des pages de statut qui listent leurs moniteurs — un modèle `Region East outage` peut emporter les pages du site Est. Un modèle existant le montre sur une carte **Portée des pages de statut**, avec **Modifier la portée des pages de statut**. Voir [Une page de statut par public](/docs/status-pages/one-status-page-per-audience).
- **Champs personnalisés** — seulement quand votre projet a des champs personnalisés d'incident : les valeurs avec lesquelles démarrent les incidents déclarés à partir de ce modèle. Chaque champ est proposé ici, pas seulement ceux que demande l'étape **Détails**, et aucun n'est obligatoire. Un modèle existant a une carte **Champs personnalisés** pour les modifier.
- **Champs personnalisés à la création** — aussi seulement quand votre projet a des champs personnalisés d'incident : ceux que demande l'étape **Détails** quand un incident est déclaré à partir de ce modèle, et ceux qui doivent être remplis. Un modèle existant a une carte **Champs personnalisés à la création** pour les modifier. Voir [Champs personnalisés à la création](#champs-personnalisés-à-la-création).
- **Astreinte** — **Politique d'astreinte**, les politiques à exécuter quand un incident créé à partir de ce modèle est déclaré.

Quelques règles rapides :

- La liste des modèles n'affiche que **Nom** et **Description**. Les lignes ne sont ni modifiables ni supprimables depuis la liste — ouvrez un modèle (`/dashboard/{projectId}/incidents/settings/templates/{modelId}`) pour le modifier.
- Quiconque peut modifier un modèle peut changer ses détails et ses ressources affectées, **État initial de l'incident** et **Changer le statut du moniteur en** compris : les Propriétaires du projet, Administrateurs du projet et Membres du projet, les Administrateurs des incidents et Membres des incidents, et un rôle avec **Edit Incident Template**.
- Les modèles prennent en charge l'import et l'export JSON, pour que vous puissiez en déplacer un d'un projet à l'autre.
- Sans modèle, la liste indique **Aucun modèle d'incident pour l'instant** avec **Créer : Modèle d'incident** juste en dessous.
- Sans modèle non plus, **Créer à partir d'un modèle** dans la liste des incidents ouvre une boîte de dialogue **Aucun modèle d'incident** qui dit où les modèles se créent, et son bouton **Créer un modèle** ouvre **Incidents → Paramètres → Modèles et notes → Modèles d'incident**.

### Comment un modèle est appliqué

Il y a deux chemins, et ils fusionnent de la même façon.

```mermaid title="Deux façons dont un modèle atteint un incident"
flowchart TB
    template["Modèle d'incident"] --> dashboard["Tableau de bord : Créer à partir d'un modèle"]
    template --> server["Serveur : un formulaire ou une étape de flux de travail"]
    dashboard --> prefill["Préremplit le formulaire de déclaration"]
    server --> merge["Remplit ce que la requête a laissé de côté"]
    prefill --> incident["Nouvel incident"]
    merge --> incident
```

- **Dans le tableau de bord** — le bouton **Créer à partir d'un modèle** de la liste des incidents ouvre un sélecteur **Sélectionner le modèle d'incident**, et la page de déclaration lit le modèle depuis le paramètre de requête `incidentTemplateId`, puis préremplit le formulaire avec le modèle plus ses équipes propriétaires et ses utilisateurs propriétaires. Son étape **Détails** suit les [champs personnalisés à la création](#champs-personnalisés-à-la-création) du modèle. Les propriétaires deviennent propriétaires de l'incident sans être notifiés, avant que les canaux Slack et Microsoft Teams de l'incident ne soient créés, si bien qu'une règle de notification qui porte sur le propriétaire de l'incident leur correspond, et qu'une règle qui invite les propriétaires d'incident dans un nouveau canal les invite aussi.
- **Sur le serveur** — un [formulaire](/docs/forms/on-submit#le-modèle-dincident) qui a un **Modèle d'incident**, et l'étape **Créer : Incident (un seul)** d'un flux de travail avec un réglage **Modèle d'incident** choisi, déclarent l'incident à partir du modèle sur le serveur. L'étape lit le modèle en tant qu'Administrateur du projet dans le projet du flux de travail ; un modèle d'un autre projet, ou un modèle supprimé, est donc refusé, et sur une offre qui n'inclut pas les modèles d'incident, l'étape est refusée avec l'offre nécessaire. Les propriétaires du modèle deviennent propriétaires de l'incident, comme dans le tableau de bord. Voir [Déclarer un incident à partir d'un modèle](/docs/workflows/components#déclarer-un-incident-à-partir-dun-modèle).

Un incident déclaré sur le serveur enregistre le modèle dans `createdIncidentTemplateId`. Seul OneUptime définit cette colonne, pour un formulaire ou une étape de flux de travail qui nomme un modèle : une clé d'API ou un utilisateur connecté ne le peut pas, et une requête qui envoie `createdIncidentTemplateId` est refusée. Pour déclarer à partir d'un modèle par l'API, lisez-le depuis `/api/incident-templates` et envoyez ses valeurs dans la requête.

> [!IMPORTANT]
> L'essentiel est la règle de fusion : **un modèle ne remplit qu'un champ que vous avez laissé indéfini**. Le titre, la description, la gravité de l'incident, l'état initial de l'incident, le statut de moniteur derrière **Changer le statut du moniteur en**, les moniteurs, hôtes, clusters Kubernetes, hôtes Docker, hôtes Podman, services, politiques d'astreinte, étiquettes et pages de statut ne sont copiés depuis le modèle que si l'appelant ou le formulaire n'a rien fourni. Ce que vous définissez explicitement l'emporte toujours, y compris un état : un incident qui nomme son état démarre dans celui-ci et prend tout de même tout le reste du modèle, comme dans le tableau de bord. Les valeurs des champs personnalisés se fusionnent champ par champ : le modèle remplit les champs sans lesquels l'incident a été déclaré, et une valeur que vous définissez — `0`, `false` et `null` compris — l'emporte sur celle du modèle.

### Champs personnalisés à la création

Les paramètres du projet décident de ce que demande l'étape **Détails** quand un incident est déclaré : **Afficher à la création** demande un champ, et **Obligatoire à la création** le rend obligatoire. Un modèle peut changer les deux pour les incidents déclarés à partir de lui. Sa carte **Champs personnalisés à la création** — et l'étape de l'assistant du même nom — liste chaque champ personnalisé d'incident dans son **Ordre**, avec un réglage chacun :

| Réglage          | Quand un incident est déclaré à partir de ce modèle                                                                                 |
| ---------------- | ----------------------------------------------------------------------------------------------------------------------------------- |
| **Par défaut**   | Le champ suit ses propres **Afficher à la création** et **Obligatoire à la création**. L'option dit lequel, comme **Par défaut (Obligatoire)**. |
| **Obligatoire**  | L'étape **Détails** demande le champ, et il doit être rempli. Un champ oui/non doit être activé.                                     |
| **Facultatif**   | L'étape demande le champ, et il peut rester vide — même quand le projet l'exige.                                                    |
| **Masqué**       | L'étape ne demande pas le champ, même quand le projet l'affiche ou l'exige. La valeur propre du modèle pour ce champ est tout de même appliquée. |

Sur la carte, un champ que le modèle règle sur **Obligatoire**, **Facultatif** ou **Masqué** affiche aussi, sous son type, ce qu'en fait le projet : **Valeur par défaut du projet : Obligatoire**, **Valeur par défaut du projet : Facultatif** ou **Valeur par défaut du projet : Non affiché**. Toute personne qui peut voir le modèle le voit.

Servez-vous-en quand les incidents d'un modèle ont besoin d'une réponse que d'autres n'ont pas — un niveau de client sur un modèle `Customer data exposure`, par exemple — ou pour écarter d'un modèle où elle n'a pas sa place une question que le projet pose partout.

- **Indexés par la variable de modèle.** Chaque réglage est enregistré sous la **Variable de modèle** du champ, qui ne change jamais ; renommer un champ conserve donc son réglage. Un champ supprimé puis recréé avec le même nom retrouve son réglage — contrairement aux questions d'un formulaire, qui désignent un champ par son ID, si bien qu'un champ supprimé puis recréé n'est plus demandé tant qu'il n'est pas ajouté de nouveau.
- **Modifier et Enregistrer les relisent.** **Modifier** sur la carte relit les champs et les réglages du modèle, avec un indicateur de chargement dans la boîte de dialogue pendant ce temps, et **Enregistrer** les relit encore une fois et n'écrit que les champs que vous y avez modifiés. Ainsi, un changement qu'un autre administrateur a fait entre-temps sur d'autres champs est conservé — y compris un réglage qu'il a donné à un champ créé pendant que votre boîte de dialogue était ouverte — et un changement que vous avez fait sur un champ supprimé entre-temps n'est pas écrit. La carte liste ensuite les champs tels qu'ils sont. S'ils ne peuvent pas être lus quand vous appuyez sur **Modifier**, la boîte de dialogue dit pourquoi et propose **Réessayer** au lieu d'**Enregistrer** ; quand vous appuyez sur **Enregistrer**, elle dit pourquoi, n'enregistre rien et garde vos choix.
- **Seul le tableau de bord les applique.** Comme **Obligatoire à la création**, ces réglages façonnent le formulaire **Déclarer un incident** et rien d'autre. Les incidents déclarés par l'API, par un flux de travail, un moniteur, Slack, Microsoft Teams ou l'IA n'y sont pas soumis, et les [formulaires](/docs/forms/building) posent leurs propres questions. Voir [Obligatoire à la création n'est vérifié que par le tableau de bord](#obligatoire-à-la-création-nest-vérifié-que-par-le-tableau-de-bord).
- **Un champ copié d'un champ personnalisé de moniteur** n'est toujours pas demandé une fois que l'incident a un moniteur, quoi que dise le modèle.
- **Quiconque peut modifier les modèles d'incident peut les changer** — Membres du projet et Membres des incidents compris — même pour un champ qu'un Administrateur du projet a rendu **Obligatoire à la création** pour tout le projet. Les réglages à l'échelle du projet, eux, demandent un Propriétaire du projet, un Administrateur du projet ou l'autorisation **Edit Incident Custom Field**.
- **Ils voyagent avec le modèle.** L'export JSON d'un modèle les inclut, et dans le projet où vous l'importez, ils s'appliquent aux champs qui ont la même **Variable de modèle**.

Par l'API, ce sont les `customFieldSettings` du modèle : un objet indexé par la **Variable de modèle** de chaque champ, avec `Required`, `Optional`, `Hidden` ou `Default` pour chaque champ.

```json title="customFieldSettings"
{
  "customFieldSettings": {
    "impact": "Required",
    "affected_location": "Optional",
    "additional_information": "Hidden"
  }
}
```

Un champ non listé suit ses propres réglages, comme avec `Default`. Une requête est refusée avec une erreur `400` quand une clé n'est pas une **Variable de modèle** valide — lettres minuscules, chiffres et tirets bas — ou qu'une valeur n'est pas l'une des quatre. Une clé qui ne correspond à aucun champ est conservée, et ignorée.

## Modèles de notes

Les modèles de notes donnent aux intervenants des textes prêts à l'emploi pour les mises à jour d'incident, pour qu'une mise à jour de page de statut à 3 h du matin ne soit pas écrite de zéro par quelqu'un à moitié endormi. Sur OneUptime Cloud, les modèles de notes nécessitent l'offre **Growth** ou supérieure.

:::steps
1. Allez dans **Incidents → Paramètres → Modèles et notes → Modèles de notes** (`/dashboard/{projectId}/incidents/settings/note-templates`). La carte s'intitule **Modèles de notes publiques ou privées pour les incidents** — une seule bibliothèque sert les deux types de notes.
2. Cliquez sur **Créer : Modèle de note d'incident** et remplissez son unique page : **Nom du modèle** et **Description du modèle**, tous deux obligatoires, puis la **Note** elle-même, en Markdown, obligatoire : le texte par lequel commence une note quand le modèle est choisi.
3. Enregistrez-le. Le modèle est proposé par **Modèles** sur les deux pages de notes, et par **Sélectionner le modèle de note** dans les boîtes de dialogue **Prendre en compte l'incident** et **Résoudre l'incident**.
:::

Comme pour les modèles d'incident, les lignes se créent et se consultent plutôt qu'elles ne se modifient dans la liste ; ouvrez un modèle pour le modifier.

**Variables.** Un modèle de note peut contenir des variables remplies avec les valeurs de l'incident quand le modèle est choisi, si bien que l'auteur voit — et peut encore modifier — le texte final avant de le publier :

| Variable                            | Remplie avec                                                       |
| ----------------------------------- | ------------------------------------------------------------------ |
| `{{incident.title}}`                | Le titre de l'incident.                                            |
| `{{incident.number}}`               | Son numéro, par exemple `INC-42` ou `#42`.                         |
| `{{incident.severity}}`             | Sa gravité.                                                        |
| `{{incident.state}}`                | Son état courant.                                                  |
| `{{incident.startedAt}}`            | Quand il a été déclaré, dans le fuseau horaire de l'auteur, avec le fuseau nommé. |
| `{{incident.labels}}`               | Ses étiquettes, séparées par des virgules.                         |
| `{{incident.affectedStatusPages}}`  | Les pages de statut où il s'affiche et qu'il notifie, que l'auteur peut voir. |
| `{{incident.customFields.<key>}}`   | La valeur d'un champ personnalisé, d'après la **Variable de modèle** du champ, que l'éditeur **Note** liste sous **Variables de modèle** avec le nom du champ. |

Les champs personnalisés s'écrivaient autrefois `{{customFields.<key>}}` ; les modèles qui l'utilisent encore sont remplis de la même façon. Une variable sans valeur, ou absente de la liste, reste exactement telle qu'elle est écrite, pour que l'auteur la remplisse. Les valeurs sont placées comme du texte : le titre d'un incident ne peut pas devenir une image, du HTML ou un lien dont le texte cache sa destination dans la note publiée, même si une adresse qu'il contient s'affiche toujours comme un lien vers cette adresse. Un champ personnalisé **Texte enrichi (Markdown)** est placé comme le Markdown qu'il est.

> [!IMPORTANT]
> Les variables de champ personnalisé, d'étiquettes et de pages de statut remplissent les propres données de votre équipe, chaque champ personnalisé qu'il soit marqué **Inclure dans les notifications aux abonnés** ou non, et une seule bibliothèque sert aussi les notes publiques, affichées sur les pages de statut de l'incident et envoyées par e-mail à leurs abonnés. Relisez le texte rempli avant de publier une note publique.

**Insérer une variable.** Vous n'avez jamais besoin de taper le nom d'une variable. L'éditeur **Note** propose les variables de trois façons, et chacune insère la variable à l'emplacement du curseur :

- **Variables de modèle**, replié sous l'éditeur : ouvrez-le pour voir chaque variable avec ce qui la remplit — les champs personnalisés d'incident du projet, par leur nom — et cliquez sur l'une d'elles.
- **Insérer une variable**, au bout de la barre d'outils de l'éditeur : la même liste, avec un champ de recherche.
- Taper `{{` dans la note ouvre la liste sous le curseur. Continuez à taper pour la restreindre, choisissez avec les flèches, et appuyez sur Entrée ou Tab pour insérer la variable ; Échap ferme la liste.

La même liste, le même bouton et le même `{{` accompagnent les autres modèles qui ont des variables : les rappels de note d'une règle SLA, le titre et la description d'épisode d'une règle de regroupement d'incidents ou d'alertes, la description d'incident et d'alerte et les notes de remédiation d'une règle de moniteur, les modèles d'une règle de taux de consommation de SLO, et les modèles de notification personnalisés des abonnés d'une page de statut.

Les modèles de notes apparaissent là où vous en avez réellement besoin : les boîtes de dialogue de confirmation **Prendre en compte l'incident** et **Résoudre l'incident** proposent toutes deux **Sélectionner le modèle de note** au-dessus du champ **Note publique**, replié sous **Ajouter une note publique**. Voir [Notes, propriétaires et fil d'incident](/docs/incidents/notes-owners-and-feed) pour les différences entre notes publiques et privées.

## Approbation des notes publiques

**Approbation des notes publiques** fait approuver les notes publiques des incidents et des épisodes d'incident avant leur publication, pour les mises à jour qui ont besoin d'un second regard avant que les clients les lisent. Elle est désactivée dans chaque projet jusqu'à ce que vous l'activiez.

:::steps
1. Allez dans **Incidents → Paramètres → Modèles et notes → Approbation des notes publiques** (`/dashboard/{projectId}/incidents/settings/public-note-approval`).
2. Sous **Qui approuve**, cliquez sur **Ajouter : Étape d'approbation** et choisissez les **Approbateurs** de l'étape : des personnes, des équipes ou les deux, chacune pouvant approuver une note pour l'étape. Un **Nom**, comme Juridique, est facultatif : les notes qui attendent l'étape l'affichent.
3. Activez **Exiger une approbation avant la publication des notes publiques**. Dès lors, une nouvelle note publique, comme la modification d'une note publiée, attend d'être approuvée.
:::

La plupart des projets n'ont besoin que d'une étape. Ajoutez-en une autre quand une note a besoin d'une seconde approbation, par exemple de votre équipe juridique après votre responsable du support. Les étapes sont approuvées dans l'ordre de la liste, que vous réorganisez par glisser-déposer, et une note est publiée quand la dernière l'approuve.

- **Chaque étape nomme quelqu'un.** Une étape a besoin d'au moins une personne ou une équipe, et l'approbation ne peut pas être activée tant qu'aucune étape ne nomme quelqu'un.
- **La dernière étape reste tant que l'approbation est activée.** Pour la supprimer, désactivez d'abord l'approbation ou ajoutez une autre étape.
- **Les changements comptent aussitôt.** Qui peut approuver est lu au moment où quelqu'un décide, et les notes qui attendent déjà suivent vos changements. Quand vous ajoutez, supprimez ou réordonnez des étapes, ou changez qui une étape nomme, chaque personne qui peut désormais approuver une note en attente et à qui on ne l'a pas encore demandé est sollicitée par ses paramètres de notification, de même que quiconque rejoint une équipe que nomme l'étape attendue par une note. Personne n'est sollicité deux fois pour la même étape d'une note. Une personne retirée de l'étape, ou de son équipe, ne peut plus décider de la note, et son message à son sujet dans Slack, Microsoft Teams ou Mattermost le dit. Une note garde les approbations qu'elle a reçues.
- **Personne n'approuve sa propre note, ni deux étapes d'une même note.** Qui a envoyé une note pour approbation ne peut ni l'approuver ni la rejeter, et qui a approuvé l'une de ses étapes ne peut pas en approuver une autre.
- **Configurer avant l'arrivée des approbateurs.** Affectez l'étape à une équipe dédiée (avec l'autorisation de lire les incidents et les notes publiques) : laissez-la vide pour retenir toutes les notes publiques jusqu'à ce que les approbateurs la rejoignent, ou placez-y au moins deux approbateurs temporaires de secours et retirez-les une fois les approbateurs permanents intégrés. Tant qu'une étape n'a aucun membre actif du projet (équipe vide, invitations en attente ou anciens membres), elle porte la mention **Aucun approbateur actif pour l'instant**, et l'interrupteur, l'éditeur ainsi que les notes en attente avertissent que les notes attendront que quelqu'un rejoigne l'équipe.

Seuls les Propriétaires du projet et les Administrateurs du projet peuvent modifier ces paramètres, et tous ceux qui lisent les notes voient qui les approuve. **Maintenance planifiée → Paramètres → Approbation des notes publiques** est la même page pour les événements de maintenance, avec son propre interrupteur et ses propres étapes. Ce que fait une note pendant qu'elle attend, et comment les approbateurs décident, est décrit dans [Approbation des notes publiques](/docs/incidents/notes-owners-and-feed#approbation-des-notes-publiques).

## Notifications aux abonnés

Lorsque quelqu'un déclare un incident, **Notifier les abonnés de la page de statut** démarre cochée, si bien que les abonnés de la page de statut sont informés de l'incident, sauf si la personne qui le déclare décoche la case. Si votre équipe travaille sur un incident avant que quiconque à l'extérieur en entende parler, faites plutôt démarrer la case décochée : allez dans **Incidents → Paramètres → Modèles et notes → Notifications aux abonnés** (`/dashboard/{projectId}/incidents/settings/subscriber-notifications`) et désactivez **Notifier les abonnés de la page de statut par défaut**. Il est activé dans chaque projet tant que vous ne le désactivez pas, et s'enregistre dès que vous le basculez. Seuls les Propriétaires du projet et les Administrateurs du projet peuvent le changer ; pour tous les autres, l'interrupteur est verrouillé et indique la permission nécessaire.

Tant qu'il est désactivé, la case démarre décochée sur **Déclarer un nouvel incident**, que l'incident soit déclaré depuis la liste des incidents, un modèle, une alerte ou un moniteur, et sa description indique qu'elle est décochée par défaut dans ce projet. Les abonnés ne sont informés que si la personne qui déclare la coche. Sur le récapitulatif, avant l'envoi, son **Non** est accompagné de **Passer à Oui**, qui coche la case sans revenir à **Ressources affectées**. Ce n'est pas proposé pour un incident privé, qu'aucune page de statut n'affiche. L'interrupteur ne change que l'état de départ de la case : l'incident enregistre l'état dans lequel la case a été laissée, et un incident déclaré sans notification reste discret, comme le décrit [Déclarer un incident](/docs/incidents/declaring-incidents).

Les formulaires d'incident de Slack et de Microsoft Teams posent aussi la question : leur case démarre comme le dit l'interrupteur, l'incident est déclaré comme elle est laissée, et le message qui le confirme dit si les abonnés de la page de statut seront notifiés, en nommant les pages de statut, ou pourquoi ils ne le seront pas. Un incident déclaré en le demandant à OneUptime AI suit l'interrupteur : rien n'y pose de question sur les abonnés, donc tant que l'interrupteur est désactivé, il est déclaré sans les notifier, et vous pouvez les informer plus tard avec une note publique. Les incidents créés autrement — par les moniteurs, ou via l'API, Terraform ou les flux de travail — gardent leur propre `shouldStatusPageSubscribersBeNotifiedOnIncidentCreated`, qui notifie les abonnés sauf s'il vaut `false`. Via l'API, l'interrupteur est le champ `notifyStatusPageSubscribersOfNewIncidentsByDefault` du projet.

## Modèles de post-mortem

Un modèle de post-mortem est le squelette du compte rendu que vous produisez après un incident — vos titres, vos questions guides, vos questions récurrentes — pour que chaque revue du projet suive la même forme. Sur OneUptime Cloud, les modèles de post-mortem nécessitent l'offre **Growth** ou supérieure.

:::steps
1. Allez dans **Incidents → Paramètres → Modèles et notes → Modèles de post-mortem** (`/dashboard/{projectId}/incidents/settings/postmortem-templates`). La carte s'intitule **Modèles de post-mortem**.
2. Cliquez sur **Créer : Modèle de post-mortem d'incident** et remplissez son unique page : **Nom du modèle** et **Description du modèle**, tous deux obligatoires, puis **Modèle de post-mortem**, le corps lui-même, en Markdown, obligatoire.
3. Enregistrez-le. La page **Post-mortem** de chaque incident propose désormais **Appliquer le modèle** : dans le menu **⋯** de la carte **Post-mortem**, et dans **Commencer par**, sous le post-mortem, tant qu'il est vide.
:::

Vous en appliquez un depuis l'incident, pas depuis les paramètres. Ouvrez un incident, choisissez **Post-mortem** dans son menu latéral (`/dashboard/{projectId}/incidents/{incidentId}/postmortem`), et utilisez **Appliquer le modèle**. Cela ouvre une boîte de dialogue **Appliquer le modèle de post-mortem** avec une liste déroulante **Sélectionner le modèle** ; un post-mortem vide reçoit aussitôt le modèle choisi, pour tous ceux qui le rédigent, et vous le modifiez comme vos propres mots. Un post-mortem déjà rédigé demande d'abord confirmation avec **Remplacer le post-mortem ?**, et garde ce qu'il disait dans son historique des versions, pour que vous puissiez le restaurer. Les épisodes d'incident ont aussi une page **Post-mortem** et puisent dans la même bibliothèque de modèles : là, le modèle s'ouvre dans la boîte de dialogue **Modifier le post-mortem**, pour le modifier avant d'enregistrer. **Appliquer le modèle** ne s'affiche qu'une fois que le projet a un modèle de post-mortem ; s'il n'y en a qu'un, il est déjà choisi. Un modèle ne change que ce que dit le post-mortem, si bien que sa présence sur la page de statut, sa date de publication et ses pièces jointes restent telles qu'elles étaient.

## Statuts de post-mortem

Le post-mortem de chaque incident est dans l'un des statuts de post-mortem du projet, si bien que **Incidents → Post-mortems** peut montrer les post-mortems qui restent à faire. Modifiez-les sous **Incidents → Paramètres → Modèles et notes → Statuts de post-mortem** (`/dashboard/{projectId}/incidents/settings/postmortem-statuses`) : un nouveau projet a **Non démarré**, **Brouillon**, **Achevé** et **Pas nécessaire**, et vous ajoutez les vôtres, comme **En relecture**, avec **Créer : Statut du post-mortem**. Sur OneUptime Cloud, ajouter ou modifier un statut nécessite l'offre **Growth** ou supérieure.

**Non démarré**, **Brouillon** et **Achevé** sont intégrés : OneUptime y place les post-mortems à mesure qu'ils sont rédigés et publiés, ils peuvent donc être renommés, mais pas supprimés ni archivés. La position d'un statut détermine si un post-mortem qui s'y trouve reste à faire, affiché sous **Compte comme**. Voir [Post-mortems](/docs/incidents/postmortems#suivre-où-en-est-chaque-post-mortem).

## Champs personnalisés

Les champs personnalisés vous permettent de porter vos propres métadonnées sur chaque incident — un nom de service interne, une référence de ticket de changement, un niveau de client — et de poser les mêmes questions chaque fois qu'un incident est déclaré, comme son impact et le moment où sa résolution est attendue. Sur OneUptime Cloud, les champs personnalisés nécessitent l'offre **Growth** ou supérieure.

:::steps
1. Allez dans **Incidents → Paramètres → Champs et flux de travail → Champs personnalisés** (`/dashboard/{projectId}/incidents/settings/custom-fields`). La page s'intitule **Champs personnalisés des incidents** et liste les champs dans leur **Ordre**, chacun avec seulement son **Nom du champ** et son **Type de champ**.
2. Cliquez sur **Créer : Champ personnalisé des incidents** et remplissez son **Nom du champ**, sa **Description du champ** et son **Type de champ** — et, pour un type liste déroulante, ses options, juste sous le type.
3. Pour demander le champ chaque fois qu'un incident est déclaré, ouvrez **Plus de champs** et activez **Afficher à la création**, et **Obligatoire à la création** s'il faut y répondre.
4. Enregistrez-le, puis faites glisser la ligne par sa poignée à l'endroit où le champ doit être listé. **Modifier** sur la ligne d'un champ ouvre le reste de ses réglages.
:::

Créer un champ demande son **Nom du champ**, sa **Description du champ** et son **Type de champ** sur une seule page — et, pour un type liste déroulante, ses options, juste sous le type. Les valeurs d'un nouveau champ se saisissent à la main. Tout le reste est sous **Plus de champs**, qui démarre replié que vous créiez ou modifiiez un champ ; replié, son en-tête nomme ce qu'il contient et montre ce qui est défini. Pour créer un champ qui copie plutôt sa valeur d'un champ personnalisé de moniteur, ouvrez le menu **Plus** (**⋯**) à côté de **Créer : Champ personnalisé des incidents** et choisissez **Créer un champ personnalisé mappé** — voir [Champs copiés d'un moniteur](#champs-copiés-dun-moniteur).

Chaque définition a :

- **Nom du champ** — obligatoire, au moins deux caractères. Le texte indicatif suggère un nom en forme d'identifiant comme `internal-service`.
- **Description du champ** — facultative.
- **Type de champ** — obligatoire. Il choisit la façon dont les données sont saisies ; les types sont listés plus bas. Les types liste déroulante ont aussi besoin de leurs options.
- **Options de la liste déroulante** — les valeurs qui apparaissent dans la liste déroulante, chacune avec une couleur facultative : le petit bouton à côté d'une option montre sa couleur et ouvre les mêmes couleurs nommées que tout autre champ de couleur, avec **Aucune couleur** en premier et **Couleur personnalisée** pour un code exact. Faites glisser une option par la poignée au début de sa ligne pour changer sa place dans la liste. Les options peuvent être ajoutées, renommées et retirées alors que des incidents ont déjà des valeurs ; voir [Modifier les options d'une liste déroulante](#modifier-les-options-dune-liste-déroulante).
- **Ordre** — la place du champ parmi les champs personnalisés de l'incident : sur la page **Champs personnalisés** de l'incident, à l'étape **Détails** et dans les messages aux abonnés. Il n'y a pas de nombre à saisir : faites glisser un champ par la poignée au début de sa ligne pour le monter ou le descendre, et un nouveau champ est ajouté à la fin. Le glisser-déposer est désactivé tant qu'un filtre ou une recherche restreint la liste.
- **Afficher à la création** — sous **Plus de champs**. Demande le champ à l'étape **Détails** quand un incident est déclaré depuis le tableau de bord (voir [Déclarer un incident](/docs/incidents/declaring-incidents)). Un modèle d'incident peut donner à n'importe quel champ une valeur de départ, affiché à la création ou non, et peut demander un champ ou l'omettre pour les incidents déclarés à partir de lui — voir [Champs personnalisés à la création](#champs-personnalisés-à-la-création). Les [formulaires](/docs/forms/building#champs-personnalisés) ne le suivent pas : un formulaire ne demande que les champs qui lui ont été ajoutés.
- **Obligatoire à la création** — sous **Plus de champs**, proposé dès qu'**Afficher à la création** est activé. L'étape **Détails** ne vous laisse pas déclarer l'incident tant que le champ n'est pas rempli, et un champ **Booléen** doit être activé. Seul le tableau de bord le vérifie ; voir [Obligatoire à la création n'est vérifié que par le tableau de bord](#obligatoire-à-la-création-nest-vérifié-que-par-le-tableau-de-bord).
- **Inclure dans les notifications aux abonnés** — sous **Plus de champs**. Envoie le champ et sa valeur aux abonnés des pages de statut avec les messages de l'incident : l'e-mail, les messages Slack et Microsoft Teams et les webhooks par défaut, mais pas les SMS. Les abonnés sont généralement extérieurs à votre équipe ; ne l'activez donc que pour des champs sans risque à partager. Voir [Abonnés et annonces](/docs/status-pages/subscribers#incidents).
- **Variable de modèle** — la clé par laquelle un modèle atteint le champ, `{{incident.customFields.<key>}}`, dans les modèles de notes et les modèles de notification personnalisés des abonnés. Elle est construite à partir du nom du champ à sa création — lettres minuscules, chiffres et tirets bas, si bien que `Expected Resolution` devient `expected_resolution`, avec `_2`, `_3` et ainsi de suite ajoutés quand un autre champ a déjà la clé — et elle ne change pas quand le champ est renommé. Personne ne la définit à la main : l'API ignore une valeur envoyée pour elle. Les modèles écrits avec l'ancien `{{customFields.<key>}}` continuent de fonctionner. Vous n'avez jamais besoin de la chercher : les éditeurs qui l'insèrent — la **Note** d'un modèle de note et les modèles de notification personnalisés des abonnés d'une page de statut pour les événements d'incident — listent la variable de chaque champ sous **Variables de modèle**, avec le nom du champ. Le formulaire **Modifier** d'un champ l'affiche aussi, en lecture seule, en bas de **Plus de champs**, avec un bouton qui la copie.

**Ordre**, **Afficher à la création**, **Obligatoire à la création**, **Inclure dans les notifications aux abonnés** et **Variable de modèle** n'existent que sur les champs personnalisés d'incident. Les champs personnalisés des moniteurs, des alertes, des événements de maintenance et des autres ressources ne les ont pas.

Les définitions vivent dans leur propre modèle ; les valeurs vivent sur l'incident lui-même, dans la colonne `customFields`. Sur un incident donné, vous les remplissez depuis **Champs personnalisés** dans le menu latéral de l'incident (`/dashboard/{projectId}/incidents/{incidentId}/custom-fields`), où les champs sont listés dans leur **Ordre**. Les modèles d'incident gardent des valeurs pour les mêmes champs dans leurs propres `customFields`.

**Une lacune à connaître.** Les définitions de champs personnalisés d'incident sont la seule partie de la famille des incidents sans déclencheurs de flux de travail — voir la section sur les flux de travail plus bas.

### Types de champs

| Type de champ                          | Saisi sous forme de                                   | Utile pour                                         |
| -------------------------------------- | ----------------------------------------------------- | -------------------------------------------------- |
| **Texte**                              | Une ligne de texte                                    | Une référence de ticket de changement, un nom de service interne |
| **Nombre**                             | Un nombre                                             | Une durée estimée en minutes, des utilisateurs touchés |
| **Booléen**                            | Un interrupteur oui/non                               | Une confirmation, « visible par les clients »      |
| **Liste déroulante (choix unique)**    | Une option dans une liste                             | Impact, région                                     |
| **Liste déroulante (choix multiple)**  | Plusieurs options dans une liste                      | Systèmes touchés                                   |
| **Date**                               | Une date                                              | Une date de renouvellement de contrat              |
| **Date et heure**                      | Une date et une heure                                 | Résolution attendue                                |
| **Texte long**                         | Plusieurs lignes de texte brut                        | Utilisateurs ou systèmes touchés, informations supplémentaires |
| **Texte enrichi (Markdown)**           | Du texte mis en forme, dans l'éditeur Markdown avec son mode visuel | Un contournement avec des liens et des listes |
| **Fichier** | Un fichier, déposé sur le champ ou choisi | Une demande de changement signée, une capture d'écran |
| **Plusieurs fichiers** | Jusqu'à 10 fichiers | Captures d'écran, journaux et captures de paquets |

**Texte long** et **Texte enrichi (Markdown)** sont disponibles pour les champs personnalisés de chaque ressource, pas seulement des incidents. Une valeur en texte enrichi est stockée comme le Markdown dans lequel elle a été écrite. Il n'y a pas de type bouton radio ni groupe de cases à cocher : utilisez une **Liste déroulante (choix unique)**, une **Liste déroulante (choix multiple)** ou un **Booléen**.

### Champs de fichier

Un champ **Fichier** contient un fichier et un champ **Plusieurs fichiers** jusqu'à 10. Sur la page **Champs personnalisés** de l'incident, déposez des fichiers sur le champ ou cliquez dessus pour les choisir : **Remplacer** change le fichier d'un champ **Fichier**, et **Supprimer** retire un fichier. La page liste chaque fichier avec son nom et sa taille, et un clic dessus le télécharge. Les champs personnalisés de toutes les autres ressources prennent des fichiers de la même façon.

| Quoi | Limite |
| --- | --- |
| Un fichier | 10 Mo |
| Un champ **Plusieurs fichiers** | 10 fichiers, 50 Mo en tout |
| Types de fichier | Fichiers PDF, Word, RTF, Excel, PowerPoint et OpenDocument, images (PNG, JPEG, GIF, WebP, BMP, TIFF, AVIF et HEIC), texte brut, fichiers Markdown, CSV et JSON, archives ZIP et captures de paquets |

- **Vérifié d'après son contenu.** Un fichier doit contenir ce que dit son type : une page web renommée `report.pdf` est donc refusée. Les images SVG ne sont pas acceptées, car elles peuvent contenir des scripts.
- **Uniquement les fichiers de votre projet.** Un champ ne prend que des fichiers envoyés dans le projet de l'incident.
- **Téléchargé, jamais ouvert dans la page.** Seule une personne qui peut voir l'incident et ses champs personnalisés peut télécharger ses fichiers.
- **Nommé, pas lié, partout ailleurs.** La liste des incidents et son export CSV, le fil, les modèles de note et les messages aux abonnés montrent un champ de fichier par les noms de ses fichiers. Le filtre de la liste demande si le champ **Contient des fichiers** ou n'a **Aucun fichier**. Slack et Microsoft Teams laissent les champs de fichier de côté parmi les champs personnalisés qu'ils permettent de modifier : ajoutez les fichiers dans OneUptime.
- **Supprimés dès que plus rien ne les garde.** Un fichier retiré ou remplacé, et les fichiers d'un incident supprimé, sont supprimés, sauf si autre chose, comme un autre incident ou un modèle, les garde encore.
- **Par l'API et Terraform.** Envoyez le fichier avec `POST /api/file` dans le projet de l'incident, avec son `name`, son `fileType` et ses octets en base64 dans `file`, puis donnez au champ l'`_id` renvoyé. Le champ se relit comme les fichiers qu'il contient, chacun avec son `fileId`, `name`, `fileType` et `size`. Dans Terraform, écrivez chaque fichier sous la forme `{ fileId = oneuptime_file.contract.id }`, pour que le plan corresponde à ce que le champ renvoie.

### Obligatoire à la création n'est vérifié que par le tableau de bord

**Obligatoire à la création** retient le formulaire **Déclarer un incident**, et rien d'autre. Les incidents qu'ouvrent un moniteur, l'API, Slack, Microsoft Teams ou l'IA ne peuvent pas remplir de formulaire ; ils sont donc créés avec le champ vide. Une fois qu'un incident existe, chaque champ reste facultatif sur sa page **Champs personnalisés**, si bien qu'un intervenant qui corrige une valeur en pleine panne n'est jamais sommé de remplir toutes les autres. Voyez-y une incitation pour les personnes qui déclarent des incidents, pas la promesse que chaque incident a une valeur.

Les [champs personnalisés à la création](#champs-personnalisés-à-la-création) d'un modèle sont pareils : ils façonnent le formulaire **Déclarer un incident** et rien d'autre. Les [formulaires](/docs/forms/building#questions-obligatoires) sont l'exception, car le serveur vérifie les questions **Obligatoire** d'un formulaire quand le formulaire est envoyé.

### Champs copiés d'un moniteur

Un champ personnalisé peut prendre sa valeur d'un champ personnalisé des moniteurs de l'incident au lieu d'être saisi — une région ou un niveau de client que vos moniteurs enregistrent déjà, par exemple. Pour en créer un, ouvrez le menu **Plus** (**⋯**) à côté de **Créer : Champ personnalisé des incidents** et choisissez **Créer un champ personnalisé mappé**. Il demande trois choses :

- **Champ du moniteur** — le champ personnalisé de moniteur à copier. Chacun est proposé, avec son type sous son nom. Le nouveau champ reçoit ce type, et les options d'une liste déroulante, si bien que les deux concordent toujours.
- **Nom du champ** — démarre avec le nom du champ du moniteur, jusqu'à ce que vous en tapiez un autre.
- **Description du champ** — facultative.

La valeur est remplie quand un incident est créé avec un moniteur, et tenue à jour quand la valeur du moniteur change. Quand les moniteurs d'un incident ont des valeurs différentes, un champ à valeur unique reste tel quel et un champ à choix multiple les reçoit toutes. La copie n'efface jamais une valeur : un incident sans moniteur garde ce qui y est saisi, et effacer la valeur du moniteur laisse les copies tranquilles. L'étape **Détails** ne demande pas un champ copié une fois que l'incident a un moniteur.

Pour copier depuis un moniteur la valeur d'un champ existant, changer le champ de moniteur qu'il copie, ou revenir à la saisie, ouvrez **Modifier** sur la ligne du champ et utilisez **Reprendre la valeur de** sous **Plus de champs**. Les champs personnalisés d'alerte et de maintenance planifiée peuvent copier depuis leurs moniteurs de la même façon.

### Valeurs des champs personnalisés par l'API

Sur `POST /api/incident` et lors des mises à jour d'un incident, `customFields` est un objet indexé par le **Nom du champ** de chaque champ :

```json title="customFields"
{
  "customFields": {
    "Impact": "Major",
    "Estimated Duration": 90,
    "Acknowledgement": true,
    "Expected Resolution": "2026-10-01T14:30:00.000Z"
  }
}
```

Une mise à jour remplace les valeurs de tous les champs personnalisés de l'incident : chaque champ qu'elle omet perd sa valeur, et un fichier que seul ce champ contenait est supprimé avec elle. Pour modifier un champ et garder les autres, lisez les `customFields` de l'incident, modifiez-y votre champ et envoyez-les tous.

Quand un utilisateur ou une clé d'API crée ou met à jour un incident, chaque valeur que la requête définit ou modifie doit convenir à son champ, sinon la requête est refusée avec une erreur `400` qui nomme le champ et la valeur envoyée :

| Type de champ                                                  | Accepte                                                        |
| -------------------------------------------------------------- | -------------------------------------------------------------- |
| **Texte**, **Texte long**, **Texte enrichi (Markdown)**        | Du texte. Un nombre, `true` ou `false` est stocké tel qu'envoyé. |
| **Nombre**                                                     | Un nombre, ou un texte qui en est un, comme `"42"`.            |
| **Booléen**                                                    | `true` ou `false`, ou le texte `"true"` ou `"false"`.          |
| **Date**, **Date et heure**                                    | Une date, de préférence sous forme de texte ISO 8601.          |
| **Liste déroulante (choix unique)**                            | L'une de ses options.                                          |
| **Liste déroulante (choix multiple)**                          | Une liste de ses options, ou une seule option.                 |
| **Fichier** | L'id d'un fichier, ou `{ "fileId": "<id>" }`, d'un fichier envoyé dans le projet de l'incident. |
| **Plusieurs fichiers** | Une liste de ceux-ci, jusqu'à 10, ou un seul. |

Pour une **Liste déroulante (choix multiple)**, le refus nomme les 10 premières entrées qui ne font pas partie de ses options, puis combien il y en a d'autres.

Ce qui n'est pas vérifié, pour que les intégrations existantes continuent de fonctionner :

- **Les valeurs que la requête laisse telles quelles.** La carte **Champs personnalisés** renvoie toutes les valeurs quand vous en enregistrez une ; une valeur stockée avant que ces vérifications n'existent, ou une option de liste déroulante retirée depuis, ne vous empêche donc jamais d'enregistrer les autres. Un choix multiple garde les entrées qu'il avait déjà.
- **Les clés qui ne sont pas le nom d'un champ personnalisé d'incident**, comme le `jiraIssueKey` qu'écrit l'[intégration Jira](/docs/integrations/jira).
- **Les valeurs vides.** `null` ou une chaîne vide efface un champ.
- **Les valeurs copiées d'un champ personnalisé de moniteur**, et les écritures que fait OneUptime lui-même.
- **Obligatoire à la création.** L'API ne demande jamais un champ.

Un incident qu'un formulaire ou l'étape **Créer : Incident (un seul)** d'un flux de travail déclare à partir d'un modèle (`createdIncidentTemplateId`) démarre avec les valeurs des champs personnalisés du modèle, fusionnées champ par champ sous celles qu'il envoie (voir [Comment un modèle est appliqué](#comment-un-modèle-est-appliqué)). Une clé d'API ne peut pas déclarer à partir d'un modèle : une requête qui envoie `createdIncidentTemplateId` est refusée.

### Renommer un champ

Les valeurs sont stockées sous le nom du champ ; renommer un champ doit donc les déplacer. Quand vous enregistrez un nouveau **Nom du champ**, OneUptime déplace la valeur du champ vers le nouveau nom sur chaque incident et chaque modèle d'incident du projet, et met à jour les vues enregistrées de la liste des incidents qui affichent le champ ou filtrent sur lui. Le déplacement ne lance aucun flux de travail **À la mise à jour : Incident**, et ne change l'heure de dernière modification d'aucun incident. La **Variable de modèle** du champ reste ce qu'elle était, si bien que les modèles de notes, les modèles de notification personnalisés des abonnés et les intégrations webhook qui l'utilisent continuent de fonctionner. Les champs personnalisés de toutes les autres ressources se renomment de la même façon, et un champ qui copie un champ de moniteur continue de le copier sous son nouveau nom.

Deux renommages sont refusés : un vers un nom qu'a déjà un autre champ personnalisé d'incident (comparé sans tenir compte de la casse), et une requête d'API qui renommerait plusieurs champs d'un coup. Les flux de travail et les clients d'API qui lisent ou écrivent une valeur sous l'ancien nom du champ doivent passer au nouveau.

Après un renommage, le champ ne contient que ses propres valeurs. Supprimer un champ laisse ses valeurs sur les incidents qui les avaient ; des incidents peuvent donc encore avoir, sous le nouveau nom, des valeurs d'un champ supprimé : le renommage les efface, plutôt que de les montrer comme les réponses de ce champ ou de les envoyer aux abonnés. Chaque incident et chaque modèle se déplacent ensemble : si le déplacement échoue, aucun ne change, le champ garde son ancien nom et l'enregistrement signale une erreur, si bien que vous pouvez simplement réessayer. Un champ **créé** avec le nom d'un champ supprimé est différent : il montre les valeurs que ce champ a laissées derrière lui, et les envoie aux abonnés une fois **Inclure dans les notifications aux abonnés** activé.

Supprimer un champ laisse les questions qui le demandent sur chaque [formulaire](/docs/forms/building#champs-personnalisés) du projet, mais elles ne sont plus posées : le constructeur de formulaires marque chacune pour que vous la supprimiez. Un champ recréé avec le même nom est un nouveau champ, et n'est pas demandé sur un formulaire tant que quelqu'un ne l'y ajoute pas. Les modèles d'incident gardent leur réglage **Champs personnalisés à la création** pour lui.

### Modifier les options d'une liste déroulante

Les options d'un champ **Liste déroulante (choix unique)** ou **Liste déroulante (choix multiple)** peuvent être modifiées à tout moment : ouvrez **Modifier** sur la ligne du champ. Un incident stocke le texte de l'option qu'on lui a donnée ; ce qu'un changement fait aux incidents qui ont une option dépend donc du changement :

| Ce que vous faites à une option          | Ce qui arrive aux incidents qui l'ont                                                                              |
| ---------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| **Ajouter** une option                   | Rien. Elle est proposée désormais.                                                                                 |
| **Renommer** l'option (changer son texte) | Ils affichent le nouveau nom. Sous l'option, le formulaire dit combien d'incidents le feront.                     |
| **Retirer** l'option (la corbeille à côté) | Ils la gardent, affichée comme _n'est plus une option_, sauf si vous choisissez pour eux une autre option sous **Ne sont plus des options**. |
| **Faire glisser** l'option par sa poignée | Rien. Seul l'ordre dans lequel les options sont listées change.                                                   |

À l'ouverture, le formulaire compte combien d'incidents ont chaque valeur. **Ne sont plus des options** liste chaque option que vous retirez et qu'un incident a encore, et chaque valeur qu'ont des incidents sans qu'elle ait jamais été une option (une valeur écrite par l'API, par exemple), chacune avec le nombre d'incidents qui l'ont. Pour chacune, gardez-la telle quelle ou choisissez l'option que ces incidents doivent avoir à la place. **Annuler** remet une option retirée par erreur.

À l'enregistrement, une option renommée et une valeur pour laquelle vous choisissez une option sont déplacées : sur chaque incident et chaque modèle d'incident du projet, dans les vues enregistrées de la liste des incidents qui filtrent dessus, et dans les réponses que les [modèles de formulaire](/docs/forms/building) donnent pour le champ. Une question de formulaire affichée seulement pour cette option reste affichée pour elle. Comme pour un champ renommé, le déplacement ne lance aucun flux de travail **À la mise à jour : Incident** et ne change l'heure de dernière modification d'aucun incident ; s'il échoue, rien ne bouge et le champ garde ses anciennes options. Les flux de travail, les clients d'API et les configurations Terraform qui écrivent une option sous son ancien texte ont besoin du nouveau texte.

Un incident dont le champ ne propose plus la valeur affiche la valeur, marquée _n'est plus une option_, sur sa page **Champs personnalisés** et dans la liste des incidents. Modifier ses autres champs la conserve ; choisissez une autre option pour la changer.

Les champs personnalisés de toutes les autres ressources fonctionnent de la même façon : moniteurs, alertes, événements de maintenance, pages de statut, politiques d'astreinte, équipes, membres d'équipe et éléments d'inventaire. Renommer une option d'un champ de moniteur, ou en ajouter une, fait de même dans les champs d'incident, d'alerte et de maintenance planifiée qui le copient (voir [Champs copiés d'un moniteur](#champs-copiés-dun-moniteur)), pour qu'ils continuent de proposer chaque valeur qu'ils copient.

Par l'API, envoyez la nouvelle liste sous `dropdownOptions`, et les renommages dans `miscDataProps` :

```json
{
  "data": { "dropdownOptions": "Facility Alpha\nFacility B" },
  "miscDataProps": {
    "renamedDropdownOptions": [{ "from": "Facility A", "to": "Facility Alpha" }]
  }
}
```

Chaque `to` doit être l'une des options du champ une fois enregistré, et chaque `from` ne peut être renommé qu'une fois. Sans `renamedDropdownOptions`, la liste change et chaque valeur stockée reste telle quelle, ce que fait aussi la modification de `dropdown_options` dans Terraform.

### Terraform

Les réglages se trouvent sur la ressource `oneuptime_incident_custom_field` sous `sort_order`, `show_on_create`, `is_required_on_create` et `include_in_subscriber_notifications`. `variable_key` est en lecture seule : la clé que OneUptime a construite à la création du champ.

Omettez `sort_order` et un nouveau champ va à la fin de la liste. Un nombre que vous donnez est conservé tel que vous l'avez écrit, et aucun autre champ ne se déplace pour lui, même quand un autre champ l'a déjà : des deux, le plus ancien s'affiche en premier.

## Mesures

Une mesure est le temps entre deux moments d'un incident. Le **délai de prise en compte** est le temps entre la déclaration d'un incident et sa prise en compte par quelqu'un ; le **délai de résolution** court de sa déclaration à sa résolution. Vous configurez une mesure une fois, et OneUptime la calcule pour chaque incident, y compris les incidents passés, et en fait un graphique, pour que vous puissiez voir si votre équipe devient plus rapide.

Allez dans **Incidents → Paramètres → Champs et flux de travail → Mesures** (`/dashboard/{projectId}/incidents/settings/measurements`) et choisissez **Créer : Mesure d'incident**. Chaque définition a un **nom**, un **point de départ** et un **point d'arrivée**. Sa **clé** permanente est construite à partir du nom pendant que vous le tapez — « Time to Detect » donne `time-to-detect` — il n'y a donc rien à remplir. Pour choisir votre propre clé, choisissez **Modifier** à côté d'elle avant de créer la mesure.

```mermaid title="Une mesure est le temps entre deux moments"
flowchart TB
    declared["L'incident est déclaré"] -->|"Délai de prise en compte"| acknowledged["L'incident est pris en compte"]
    declared -->|"Délai de résolution"| resolved["L'incident est résolu"]
    resolved -->|"Délai du post-mortem"| postmortem["Le post-mortem est publié"]
```

Les alertes et les événements de maintenance ont la même fonctionnalité, dans **Alertes → Paramètres → Modèles et champs → Mesures** et **Maintenance planifiée → Paramètres → Mesures**. Tout ce qui suit s'applique aux trois, chacun avec ses propres moments.

### Mesures prêtes à l'emploi

Le formulaire s'ouvre sur **Que voulez-vous mesurer ?**. Choisissez l'une de ces mesures et son nom, sa description et ses deux moments sont remplis : **Suivant** montre les moments, et la mesure est créée depuis cette dernière étape.

| Où                       | Mesure                                      | Commence quand                                    | Se termine quand                       |
| ------------------------ | ------------------------------------------- | ------------------------------------------------- | -------------------------------------- |
| Incidents                | **Délai de prise en compte**                | L'incident est déclaré                            | L'incident est pris en compte          |
| Incidents                | **Délai de prise en compte après l'alerte** | Quelqu'un est alerté pour la première fois                    | L'incident est pris en compte          |
| Incidents                | **Délai de résolution**                     | L'incident est déclaré                            | L'incident est résolu                  |
| Incidents                | **Délai du post-mortem**                    | L'incident est résolu                             | Le post-mortem est publié              |
| Alertes                  | **Délai de prise en compte**                | L'alerte est créée                                | L'alerte est prise en compte           |
| Alertes                  | **Délai de prise en compte après l'alerte** | Quelqu'un est alerté pour la première fois                    | L'alerte est prise en compte           |
| Alertes                  | **Délai de résolution**                     | L'alerte est créée                                | L'alerte est résolue                   |
| Maintenance planifiée    | **Retard au démarrage**                     | La maintenance doit commencer selon le planning   | La maintenance commence                |
| Maintenance planifiée    | **Dépassement**                             | La maintenance doit se terminer selon le planning | La maintenance se termine              |
| Maintenance planifiée    | **Durée de la maintenance**                 | La maintenance commence                           | La maintenance se termine              |

Choisissez **Autre chose** pour choisir vous-même les deux moments. Un nom que vous avez tapé est conservé quand vous choisissez l'une de ces mesures.

### Choisir les deux moments

La deuxième étape, **Début et fin**, a **Commence quand** et **Se termine quand**. Chacun liste, en mots simples, les moments où une mesure peut commencer ou se terminer. Une nouvelle mesure commence quand l'incident est déclaré ; la plupart du temps, vous ne choisissez donc que l'endroit où elle se termine.

| Moment                                       | Quand il se produit                                                          | Stocké dans l'API sous                                |
| -------------------------------------------- | ---------------------------------------------------------------------------- | ----------------------------------------------------- |
| **L'incident est déclaré**                   | Quand l'incident a commencé dans OneUptime : à sa création, sauf si quelqu'un a défini une heure antérieure. | `Declared At` (`Timeline Start` est le même instant) |
| **Quelqu'un est alerté pour la première fois**           | Quand une politique d'astreinte ou un appel direct alerte quelqu'un pour la première fois au sujet de l'incident — voir plus bas. | `First Paged At`                                      |
| **L'incident est pris en compte**            | Quand il atteint votre état pris en compte, ou tout état qui le suit (une résolution directe depuis le départ compte aussi). | `State Role Entered`, rôle `Acknowledged`  |
| **L'incident est résolu**                    | Quand il atteint votre état résolu.                                          | `State Role Entered`, rôle `Resolved`                 |
| **Le post-mortem est publié**                | Quand le post-mortem de l'incident est publié.                               | `Postmortem Posted At`                                |
| **L'incident passe dans un état de votre choix** | N'importe lequel de vos états d'incident. Le formulaire demande alors lequel. | `State Entered`, avec l'état                      |
| **L'impact commence**                        | Quand les clients ont été touchés pour la première fois — voir plus bas.     | `Impact Started At`                                   |
| **L'incident passe dans son premier état**   | Quand il atteint l'état dans lequel démarrent les nouveaux incidents, comme Identifié. | `State Role Entered`, rôle `Created`        |
| **L'incident est créé dans OneUptime**       | En général le même moment que sa déclaration.                                | `Created At`                                          |

Les alertes commencent à **L'alerte est créée** et n'ont pas de post-mortem ; la maintenance planifiée ajoute **La maintenance doit commencer selon le planning** et **La maintenance doit se terminer selon le planning**, la fenêtre prévue, à côté de **La maintenance commence**, **La maintenance se termine** et **La maintenance est achevée**.

Atteindre l'état **pris en compte** ou **résolu** suit l'état qui joue ce rôle, si bien que cela continue de fonctionner si vous renommez ou remplacez l'état. **Un état de votre choix** est lié à cet état précis.

### Plus de champs

Quelques options que la plupart des mesures ne changent jamais sont repliées sous **Plus de champs** à la fin de l'étape **Début et fin**, réglées sur les valeurs par défaut qu'utilise aussi l'API. Replié, son en-tête les nomme et montre celles qui sont modifiées.

- **Si le début se produit plusieurs fois** et **Si la fin se produit plusieurs fois** apparaissent pour un moment qui atteint un état. Un incident rouvert peut atteindre de nouveau le même état. **Utiliser la première fois** est la valeur par défaut et correspond aux délais intégrés des incidents ; **Utiliser la dernière fois** suit un incident rouvert jusqu'à son dernier passage.
- **Afficher les durées en** est l'unité qu'utilisent les graphiques de la mesure. **Automatique** est la valeur par défaut : elle enregistre des secondes, que les graphiques affichent en secondes, minutes, heures ou jours à mesure que les nombres grandissent. **Minutes**, **Heures** ou **Jours** gardent un graphique dans une seule unité. Chaque point est écrit dans l'unité choisie, et la changer réécrit les points de la mesure dans la nouvelle.
- **Résumé du graphique** est la façon dont **Voir le graphique** résume de nombreux incidents : **Moyenne** par défaut, ou **Médiane**, le 90e, 95e ou 99e centile, **La plus longue** ou **La plus courte**.
- **Afficher sur les pages des incidents** place la mesure dans la carte **Mesures** de la page de chaque incident (voir plus bas). C'est activé par défaut ; désactivez-le pour une mesure que vous ne voulez qu'en graphique. Les alertes et la maintenance planifiée l'appellent **Afficher sur les pages des alertes** et **Afficher sur les pages des événements de maintenance**.

Modifier une mesure ajoute un interrupteur **Activé** : désactivez-le pour cesser de mesurer les incidents. Ses nombres disparaissent des graphiques et des pages des incidents, passés compris, jusqu'à ce que vous le réactiviez.

### Ce que rapporte une mesure

| Statut             | Signification                                                                              |
| ------------------ | ----------------------------------------------------------------------------------------- |
| **Recorded**       | Les deux moments ont eu lieu. La durée est sur l'incident et dans le graphique.            |
| **En attente**     | Un moment n'a pas encore eu lieu, mais le peut encore — l'incident est toujours ouvert.    |
| **Not Applicable** | Un moment ne peut jamais avoir lieu — l'état a été sauté, ou l'heure n'a jamais été enregistrée. |
| **Invalid**        | Les deux moments ont eu lieu, mais la fin est avant le début. Vos heures enregistrées se contredisent. |

Seules les valeurs **Recorded** deviennent des points de graphique. Un moment sauté n'écrit rien plutôt qu'un zéro, pour ne pas tirer une moyenne vers lui.

**Invalid** est le statut à surveiller. C'est ce que dit une mesure quand la chronologie à partir de laquelle elle a été calculée est fausse — par exemple une fin 17 minutes avant son début. C'est volontairement plus voyant qu'un nombre d'apparence plausible que personne ne remet en question.

### Sur la page de chaque incident

La page de chaque incident montre ses propres mesures dans une carte **Mesures**, juste sous **Détails de l'incident**, dans l'ordre de la liste de cette page de paramètres. Chacune dit ce qu'elle mesure — **Déclaré → Pris en compte** — et ce qu'elle affiche pour cet incident :

| Elle affiche                       | Quand                                                                                                                            |
| ---------------------------------- | -------------------------------------------------------------------------------------------------------------------------------- |
| Une durée, comme **4 minutes**     | Les deux moments ont eu lieu (**Recorded**). Elle est dans l'unité de la mesure : **Automatique** se lit comme les autres durées de la page, **1 heure et 5 minutes**, et **Heures** se lit **1,5 heure**. |
| **En cours depuis 12 minutes**     | Le compteur a démarré et la fin n'a pas encore eu lieu. Il augmente tant que la page est ouverte.                                |
| **Pas encore commencé**            | Le début n'a pas encore eu lieu, ou est une heure encore à venir, comme le début planifié d'un événement de maintenance.          |
| **Non atteint**                    | L'incident est résolu, et le moment qu'attendait la mesure n'est jamais arrivé — un incident résolu sans avoir été pris en compte, ou sans que personne n'ait été alerté. |
| **Non mesuré**                     | Un moment ne peut jamais avoir lieu (**Not Applicable**), avec la raison, comme un état sauté.                                   |
| **Se termine avant de commencer**  | Les heures enregistrées se contredisent (**Invalid**), avec l'écart entre elles.                                                 |
| **Pas encore calculé**             | OneUptime ne l'a pas encore calculée pour cet incident, comme juste après la création de la mesure.                              |

Une mesure dont vous changez le début ou la fin continue d'afficher son ancienne valeur sur chaque incident jusqu'à ce que OneUptime l'ait recalculée, comme le fait son graphique. Juste après un changement d'état depuis l'en-tête de l'incident, la carte affiche les nouvelles valeurs dès que OneUptime les a calculées, en général immédiatement.

Les alertes et les événements de maintenance ont la même carte sur leurs pages. Pour un événement de maintenance, **Non atteint** arrive une fois l'événement terminé : une fois qu'il est dans l'état terminé ou dans l'état achevé, ou dans l'un de vos états placé après l'état terminé. Ses moments suivent les mêmes positions : **La maintenance commence**, **La maintenance se termine** et **La maintenance est achevée** sont les passages dans un état où l'événement est en cours, terminé ou achevé depuis un état où il ne l'était pas — un événement achevé directement depuis l'état en cours se termine donc là, un événement passé de l'état terminé directement à l'un de vos états placé après l'état achevé y est achevé, et passer de l'état achevé à un tel état n'achève rien de nouveau. Voir [Événements de maintenance](/docs/status-pages/subscribers#événements-de-maintenance). La carte est omise quand aucune mesure activée n'a **Afficher sur les pages des incidents** activé, et pour une personne qui ne peut pas lire les mesures.

### Début de l'impact, et pourquoi il est vide

**Début de l'impact** est un champ de l'incident, et de l'alerte. Il est vide par défaut et OneUptime ne le remplit jamais. Il est enregistré par un formulaire d'incident qui demande quand l'impact a commencé (voir [Formulaires](/docs/forms/index)), ou par l'API. Tant qu'il n'est pas enregistré, une mesure qui commence ou se termine à **L'impact commence** n'a pas de nombre pour cet incident.

C'est voulu. `Declared At` enregistre quand OneUptime l'a appris, ce qui, pour un incident déclenché par un moniteur, est le moment où les critères ont été traités — pas celui où l'impact a commencé. Si « Time to Detect » prenait par défaut comme début le même horodatage que celui de sa fin, chaque incident rapporterait zéro et le graphique dirait « nous détectons instantanément ». Un champ vide et une mesure **Not Applicable** disent la vérité : personne n'a enregistré quand cela a commencé.

### Délai de prise en compte après l'alerte

La mesure **Délai de prise en compte** court à partir de la déclaration de l'incident ; un incident pour lequel personne n'est alerté avant le matin affiche donc des heures d'attente qu'aucune personne d'astreinte n'a vues. La mesure **Délai de prise en compte après l'alerte** court plutôt à partir de **Quelqu'un est alerté pour la première fois** : la première fois qu'une politique d'astreinte ou un appel direct a alerté quelqu'un au sujet de l'incident. Elle se termine quand l'incident est pris en compte, selon la même règle que le délai de prise en compte.

OneUptime enregistre ce moment sur l'incident, et sur l'alerte, sous `First Paged At`, une seule fois, et ne le déplace jamais. Seule compte une alerte effectivement partie : dans la **Chronologie d'exécution** d'une politique d'astreinte ou d'un appel direct, une personne dont l'alerte a été envoyée, prise en compte ou escaladée. Une étape marquée **Non envoyé** ou terminée en **Erreur** ne compte pas, pas plus qu'une politique qui a démarré sans alerter personne, comme une politique dont le planning n'avait personne d'astreinte. Les incidents pour lesquels quelqu'un a été alerté avant que `First Paged At` existe reçoivent le leur de leurs exécutions d'astreinte.

Un incident pour lequel personne n'a été alerté n'a pas de valeur : **Pas encore commencé** tant qu'il est ouvert, et **Non atteint** une fois résolu. Le graphique peut être réparti par gravité, pour que vous voyiez à quelle vitesse chaque gravité obtient une réponse une fois quelqu'un alerté. La page de l'incident l'indique aussi : sous l'état qui l'a pris en compte, son en-tête ajoute combien de temps après la première alerte c'était, par exemple **4 minutes après l'alerte**. La métrique du délai de prise en compte et le MTTA des résumés Slack et Microsoft Teams comptent toujours à partir de la déclaration de l'incident.

### Corriger un horodatage erroné

Chaque mesure est recalculée de zéro chaque fois que les données sous-jacentes changent — une entrée de chronologie d'état créée, modifiée ou supprimée, `Impact Started At`, `Declared At` ou `Postmortem Posted At` corrigé sur l'incident, ou le départ de sa première alerte. Rien n'est rapiécé par incréments ; il n'y a donc aucune valeur périmée à réparer.

Le champ **Commence le** d'une entrée de chronologie d'état est modifiable. Si un incident a été pris en compte à 09:12 mais que l'entrée indique 09:29, corrigez l'entrée et chaque mesure qui en découle suit. L'entrée précédente se termine alors à la nouvelle heure, qui doit se situer entre les débuts des entrées précédente et suivante.

### Graphiques, API et Terraform

Choisissez **Voir le graphique** sur une mesure pour ouvrir son graphique dans l'explorateur de métriques, sur le mois écoulé, résumé à sa façon. Chaque mesure activée écrit une métrique nommée `oneuptime.incident.measurement.<key>`, que vous pouvez aussi ajouter à n'importe quel tableau de bord. Les alertes utilisent `oneuptime.alert.measurement.<key>` et la maintenance planifiée `oneuptime.scheduled-maintenance.measurement.<key>`. La colonne **Clé** de la liste, masquée par défaut, montre la clé de chaque mesure.

Les définitions sont des ressources d'API ordinaires ; le fournisseur Terraform les gère donc sous `oneuptime_incident_measurement`, `oneuptime_alert_measurement` et `oneuptime_scheduled_maintenance_measurement`. Les valeurs calculées sont en lecture seule et apparaissent comme sources de données. Omises, les options sous **Plus de champs** prennent les mêmes valeurs par défaut que dans le tableau de bord : `unit` vaut `seconds` (ou `minutes`, `hours`, `days`), `aggregation_type` vaut `Avg` (ou `P50`, `P90`, `P95`, `P99`, `Max`, `Min`), et `start_state_occurrence` et `end_state_occurrence` valent `First` (ou `Last`). `show_on_incident_view` (`show_on_alert_view`, `show_on_scheduled_maintenance_view`) vaut `true`.

La **clé** est permanente parce qu'elle fait partie du nom de la métrique — la changer rendrait la série orpheline. Renommez la mesure librement ; la clé reste.

Par l'API et dans Terraform, la clé peut aussi être omise : elle est construite à partir du nom, avec `-2`, `-3` et ainsi de suite ajoutés quand une autre mesure du projet l'a déjà. Une clé que vous envoyez est conservée telle que vous l'avez écrite. Elle doit être faite de lettres minuscules, de chiffres et de traits d'union, commencer par une lettre ou un chiffre, compter au plus 50 caractères, et aucune autre mesure du projet ne doit l'avoir.

### Migrer depuis une autre plateforme d'incidents

Si vous venez d'un outil avec des définitions de mesures déclaratives, elles se transposent directement :

| Leur mesure             | À configurer ici comme                                                                              |
| ----------------------- | --------------------------------------------------------------------------------------------------- |
| Time to Detect          | **Autre chose** : **L'impact commence** → **L'incident est déclaré**                                |
| Time to Acknowledge     | Le **Délai de prise en compte** prêt à l'emploi                                                     |
| Time to Mitigate        | **Autre chose** : **L'incident est déclaré** → **L'incident passe dans un état de votre choix**, un état **Atténué** que vous ajoutez entre Pris en compte et Résolu |
| Time to Resolve         | Le **Délai de résolution** prêt à l'emploi                                                          |

Time to Mitigate a besoin d'un état qui n'existe pas par défaut. Ajoutez-le dans **Incidents → Paramètres → États et gravités → État de l'incident** — un nouvel état est ajouté juste au-dessus de l'état résolu, et vous pouvez le faire glisser n'importe où entre les autres.

> [!NOTE]
> **Une chose à savoir sur l'historique.** Une mesure que vous créez aujourd'hui est aussi calculée pour les incidents passés, en arrière-plan : la valeur sur chaque incident et son point sur le graphique. Changer le début ou la fin d'une mesure, ou son unité, la recalcule pour chaque incident. Pour garder les anciens nombres, créez plutôt une nouvelle mesure.

## Rôles d'incident

Les rôles d'incident sont les fonctions nommées auxquelles vous affectez des personnes pendant une intervention. Définissez-les dans **Incidents → Paramètres → Champs et flux de travail → Rôles d'incident** (`/dashboard/{projectId}/incidents/settings/roles`). Le tableau liste le nom et la description de chaque rôle.

Un nouveau projet démarre avec un rôle, **Responsable d'incident**, la personne qui dirige l'intervention. OneUptime le pourvoit pour vous : quand vous déclarez un incident depuis le tableau de bord sans choisir personne pour ce rôle, vous devenez son Responsable d'incident, et un incident qui n'en a toujours pas reçoit la première personne qui change son état, sauf si elle tient déjà un autre rôle sur lui. Responsable d'incident peut être renommé, mais pas supprimé, et il est toujours tenu par une seule personne. Son **Supprimer** est verrouillé, et dit pourquoi.

Ajoutez les autres rôles qu'utilise votre équipe, comme Intervenant, Responsable de la communication ou Scribe, avec **Créer : Rôle d'incident**. Le formulaire tient sur une page : un nom et une description, puis **Plus de champs**, replié, avec **Autoriser plusieurs utilisateurs**, l'icône du rôle et sa couleur. La couleur d'un nouveau rôle est déjà choisie, une que les rôles de la liste n'utilisent pas encore, et l'icône est facultative ; vous n'ouvrez donc **Plus de champs** que pour les changer. Un rôle est tenu par une seule personne par incident, sauf si vous activez **Autoriser plusieurs utilisateurs**. Tant que quelqu'un le tient, une deuxième personne est refusée, y compris par l'API et dans un flux de travail, avec le nom de la personne qui le tient : transmettez-le plutôt avec **Réattribuer**. Les projets créés par des versions antérieures de OneUptime démarraient aussi avec Responder, Communications Lead et Observer. Ils les gardent jusqu'à ce que vous les supprimiez. Sur OneUptime Cloud, ajouter ou modifier un rôle nécessite l'offre **Growth** ou supérieure.

Les rôles ne sont que des définitions. Vous y affectez des personnes incident par incident — l'assistant de déclaration le demande à son étape **Astreinte et rôles**, avec un champ **Attribuer les rôles de l'incident**, et chaque incident a une page **Rôles** dans son menu latéral. Les critères d'un moniteur et une règle de regroupement d'incidents peuvent choisir des personnes pour eux à l'avance. Chacun de ces formulaires le demande avec les mêmes cartes, une par rôle : un rôle marqué **Principal** est Responsable d'incident ou un autre rôle principal, et un rôle tenu par une personne retire son sélecteur une fois qu'il en a une. Sur la carte **Rôles** d'un incident, un rôle qui accepte plusieurs personnes propose **Ajouter d'autres**. **Réattribuer** transmet un rôle de la personne qui le tient à quelqu'un d'autre en une seule étape, et demande l'autorisation de modifier les rôles de l'incident (**Edit Incident Member** dans un rôle personnalisé) ; **Supprimer** retire quelqu'un d'un rôle, et demande **Delete Incident Member**. Sur un incident que votre autorisation n'atteint pas, parce qu'elle est limitée à certaines étiquettes ou aux incidents dont vous êtes propriétaire, ils sont verrouillés et disent pourquoi.

### Archiver un rôle

Archivez un rôle que votre équipe n'utilise plus depuis le menu **⋯** de sa ligne, au lieu de le supprimer. Les personnes qui l'occupent sur un incident le conservent, mais personne ne peut plus le recevoir : les sélecteurs de rôles l'excluent, ou ne l'affichent qu'avec les personnes qui l'occupent, et l'API le refuse. Le rôle principal, et tout rôle qui ne peut pas être supprimé, ne peuvent pas être archivés. Les rôles archivés sont listés à part, dans la section repliée **Rôles d'incident archivés**, où **Désarchiver** en remet un.

## Préfixes de numéro

Chaque incident reçoit un numéro d'un compteur propre au projet. Sans préfixe, il s'affiche `#42` ; avec un préfixe, `INC-42`. Si votre équipe dit « INC-42 » à voix haute, faites-le dire au produit aussi. Les nouveaux projets démarrent avec `INC-` pour les incidents et `IE-` pour les épisodes d'incident.

Allez dans **Incidents → Paramètres → Numérotation** (`/dashboard/{projectId}/incidents/settings/numbering`). La carte **Préfixe de numéro** a une ligne pour **Incidents** et une pour **Épisodes d'incident**. Chacune montre son préfixe et un exemple du numéro qu'il donne : `INC-`, puis **Exemple :** `INC-42`. Un projet sans préfixe affiche **Aucun préfixe** et `#42`.

:::steps
1. Cliquez sur **Mettre à jour**. La boîte de dialogue **Modifier le préfixe de numéro** s'ouvre, avec deux champs : **Préfixe de numéro d'incident** (texte indicatif `INC-`) et **Préfixe de numéro d'épisode d'incident** (texte indicatif `IE-`).
2. Saisissez le préfixe. Sous chaque champ, **Aperçu :** montre le numéro pendant la saisie, si bien que vous voyez `OPS-42` avant d'enregistrer `OPS-`. Laissez un champ vide pour revenir à `#`.
3. Cliquez sur **Enregistrer les modifications**. Les incidents et les épisodes créés à partir de maintenant reçoivent le nouveau préfixe.
:::

Un préfixe :

- compte jusqu'à 20 caractères ;
- utilise des lettres (de n'importe quel alphabet), des chiffres et `-` `_` `.` `/` `:` `#` — pas d'espaces, ni rien que Markdown, Slack ou HTML liraient comme de la mise en forme ;
- ne se termine pas par un chiffre, qui se confondrait avec le numéro : `SEV1` ferait de l'incident 42 `SEV142`.

La boîte de dialogue dit ce qui ne va pas avant l'enregistrement, et l'API refuse les mêmes préfixes. Les espaces autour d'un préfixe sont supprimés.

**Ce que change un nouveau préfixe.** Seuls les incidents et les épisodes créés après l'enregistrement reçoivent le nouveau préfixe. Chacun des existants garde le numéro qu'il a reçu : la valeur préfixée est stockée sur l'incident sous `incidentNumberWithPrefix`, et c'est elle qu'utilisent la liste des incidents, l'en-tête de l'incident, les notifications et les noms des canaux Slack et Microsoft Teams de l'incident. Le compteur continue : si le dernier incident était `INC-41` et que vous passez à `OPS-`, le suivant est `OPS-42`.

Les Propriétaires du projet, les Administrateurs du projet et toute personne ayant **Edit Project** peuvent changer les préfixes. Tous les autres les voient avec le bouton **Mettre à jour** verrouillé.

Les alertes et les événements de maintenance ont la même page : **Alertes → Paramètres → Numérotation** pour les numéros d'alerte et d'épisode d'alerte (`ALT-` et `AE-` pour les nouveaux projets), et **Maintenance planifiée → Paramètres → Numérotation** pour les numéros d'événement (`SM-`). Dans les trois, les anciennes adresses de la page fonctionnent toujours et ouvrent **Numérotation** : **Plus de paramètres** (`…/settings/more`) et **Préfixe de numéro** (`…/settings/number-prefix`).

## Prochains numéros

Chaque nouvel incident reçoit le numéro qui suit le plus élevé utilisé à ce jour, et chaque nouvel épisode aussi : `INC-1`, `INC-2`, `INC-3` dès le premier d'un projet. Vous venez d'un autre outil ? Faites commencer les numéros de OneUptime après le dernier de cet outil, pour qu'un numéro ne désigne jamais deux incidents différents : une équipe dont le dernier incident dans son ancien outil était `INC-2345` règle le prochain numéro sur `2346`, ou sur `10000` pour distinguer d'un coup d'œil ses incidents OneUptime.

La carte **Prochain numéro**, sous **Préfixe de numéro** sur la même page, a une ligne pour **Incidents** et une pour **Épisodes d'incident**. Chacune montre le numéro que reçoit le suivant, avec son préfixe, puis **Le plus élevé à ce jour :** et le numéro le plus élevé utilisé, ou **Aucun utilisé pour l'instant**.

:::steps
1. Cliquez sur **Mettre à jour** sur la carte **Prochain numéro**. La boîte de dialogue **Modifier le prochain numéro** s'ouvre, avec **Prochain numéro d'incident** et **Prochain numéro d'épisode d'incident**, chacun rempli avec le numéro qui vient ensuite et indiquant ce qu'il doit dépasser.
2. Saisissez le numéro que doit recevoir le suivant. Sous chaque champ, **Aperçu :** le montre avec son préfixe, si bien que vous voyez `INC-10000` avant d'enregistrer `10000`.
3. Cliquez sur **Enregistrer les modifications**. Le prochain incident reçoit ce numéro, et les suivants comptent à partir de là : `INC-10000`, `INC-10001`.
:::

Un prochain numéro :

- est un nombre entier de 1 à 1 000 000 000 ;
- doit être supérieur au numéro le plus élevé utilisé à ce jour — les incidents supprimés comptent aussi —, pour qu'un numéro ne soit jamais utilisé deux fois ;
- peut être redescendu tant qu'aucun incident ne l'a utilisé : une faute de frappe comme `100000` au lieu de `10000` se corrige en enregistrant `10000`.

La boîte de dialogue dit ce qui ne va pas avant l'enregistrement, et seuls les numéros que vous avez changés sont enregistrés. Le serveur vérifie les mêmes règles, et si un incident a pris le numéro pendant que la boîte de dialogue était ouverte, il le dit et la boîte de dialogue affiche le nouveau numéro le plus élevé.

**Ce que change un nouveau prochain numéro.** Les incidents et les épisodes existants gardent leur numéro. Le serveur attribue chaque numéro en une seule étape à la création de l'enregistrement, si bien que des incidents déclarés au même moment — par un moniteur, un flux de travail et une personne — reçoivent chacun leur propre numéro, même pendant que quelqu'un change le prochain numéro. Dans l'API et dans Terraform, le prochain numéro est le point de départ des numéros : `incidentNumbersStartAt` et `incidentEpisodeNumbersStartAt` du projet (`incident_numbers_start_at` et `incident_episode_numbers_start_at` dans Terraform). Une valeur égale ou inférieure au numéro le plus élevé utilisé est refusée, et la valeur déjà définie, renvoyée telle quelle, est acceptée, si bien qu'un apply Terraform réussit encore une fois que des incidents l'ont dépassée.

Les Propriétaires du projet, les Administrateurs du projet et toute personne ayant **Edit Project** peuvent changer les prochains numéros, comme les préfixes. Tous les autres les voient avec le bouton **Mettre à jour** verrouillé.

Les alertes et les événements de maintenance ont la même carte sur leurs pages **Numérotation** : **Prochain numéro d'alerte** et **Prochain numéro d'épisode d'alerte**, et **Prochain numéro de maintenance planifiée**. [Importer depuis un autre outil](/docs/moving-to-oneuptime/incident-io) reprend votre configuration, pas vos incidents passés, et laisse donc les numéros tels quels : définissez les prochains numéros avant que le premier incident soit déclaré dans OneUptime.

## Interrupteurs d'alertes liées

Lier des alertes à un incident ne change jamais leur état à lui seul. Trois interrupteurs de projet, sur la carte **Alertes liées** de **Incidents → Paramètres → Champs et flux de travail → Alertes liées** (`/dashboard/{projectId}/incidents/settings/linked-alerts`), gardent l'incident et ses alertes liées en phase : les deux premiers permettent à l'incident d'emmener ses alertes liées avec lui, et le troisième permet aux alertes de résoudre l'incident :

- **Prendre en compte les alertes liées quand l'incident est pris en compte** — prendre l'incident en compte prend en compte chaque alerte liée qui ne l'est pas encore, ce qui arrête les escalades d'astreinte de ces alertes.
- **Résoudre les alertes liées quand l'incident est résolu** — résoudre l'incident résout chaque alerte liée qui ne l'est pas encore, sauf une alerte encore liée à un autre incident non résolu.
- **Résoudre l'incident lorsque toutes les alertes liées sont résolues** — résoudre la dernière alerte non résolue liée à un incident ouvert résout aussi l'incident. Une alerte liée à plusieurs incidents résout chacun d'eux dont les autres alertes liées sont déjà résolues.

Les deux premiers sont activés pour les nouveaux projets ; un projet créé avant qu'ils ne soient activés par défaut garde le réglage qu'il avait. Le troisième est désactivé jusqu'à ce que vous l'activiez, car résoudre un incident peut mettre à jour ses pages de statut et notifier leurs abonnés. Chacun est un interrupteur qui s'enregistre dès que vous le basculez. Seuls les Propriétaires du projet et les Administrateurs du projet peuvent les changer ; pour tous les autres, les interrupteurs sont verrouillés et indiquent l'autorisation nécessaire. Les états sont comparés selon leur ordre, les états personnalisés comptent donc ; les alertes ne reculent jamais, rouvrir un incident ne rouvre pas ses alertes, et une alerte liée à un incident déjà pris en compte ou résolu est alignée au moment de la liaison. Activer l'un des deux premiers confie les états des alertes liées à l'incident : quiconque peut changer l'état d'un incident, ou lier une alerte à un incident déjà pris en compte ou résolu, déplace aussi les alertes, sans avoir besoin de l'autorisation de modifier les alertes. Activer le troisième confie la résolution de l'incident à ses alertes : quiconque résout la dernière d'entre elles résout l'incident, sans avoir besoin de l'autorisation de le modifier. [Alertes liées](/docs/incidents/linked-alerts) donne toutes les règles, y compris pourquoi résoudre une alerte dont le moniteur est toujours en échec fait lever une nouvelle alerte au moniteur.

## Appartenance aux épisodes

Un incident peut faire partie de plusieurs épisodes à la fois. **Incidents → Paramètres → Champs et flux de travail → Appartenance aux épisodes** (`/dashboard/{projectId}/incidents/settings/episode-membership`) a un seul interrupteur, **Un incident ne peut faire partie que d'un seul épisode** : tant qu'il est activé, un incident qui fait partie d'un épisode n'est ajouté à aucun autre, ni depuis le tableau de bord, ni par l'API, un flux de travail ou une règle de regroupement, s'il n'est pas d'abord retiré de cet épisode. Il est désactivé tant que vous ne l'activez pas, et s'enregistre dès que vous le basculez. Seuls les Propriétaires du projet et les Administrateurs du projet peuvent le changer ; pour tous les autres, l'interrupteur est verrouillé et indique la permission nécessaire. L'activer ne retire aucun incident d'un épisode. [Un seul épisode par incident](/docs/incidents/episodes#un-seul-épisode-par-incident) décrit ce que fait chaque façon d'ajouter tant qu'il est activé.

## Politique d'astreinte

La sélection d'une politique d'astreinte lors de la déclaration d'un incident est facultative par défaut. **Incidents → Paramètres → Champs et flux de travail → Politique d'astreinte** (`/dashboard/{projectId}/incidents/settings/on-call-policy`) propose un interrupteur, **Exiger une politique d'astreinte lors de la déclaration d'un incident** : lorsqu'il est activé, toute personne déclarant un incident ouvert à la main — depuis le tableau de bord, Slack ou Microsoft Teams — doit choisir au moins une politique d'astreinte ou utiliser un modèle d'incident qui en définit déjà une. Il est désactivé jusqu'à ce que vous l'activiez et s'enregistre immédiatement. Seuls les Propriétaires du projet et les Administrateurs du projet peuvent le modifier ; pour les autres, il est verrouillé et indique l'autorisation requise. Son activation exige au moins une politique d'astreinte active dans le projet et, tant qu'il est activé, la dernière politique active ne peut être ni supprimée ni archivée. Enregistrer un incident qui démarre déjà acquitté ou résolu laisse le choix facultatif, et les incidents ouverts par des moniteurs, règles, flux de travail, formulaires ou l'API ne sont pas concernés. Tant qu'il est activé, **Démarrer les incidents déclarés manuellement à l'état acquitté** n'a aucun effet car chaque incident ouvert déclaré à la main appelle une politique d'astreinte. Par l'API, l'interrupteur est le champ `requireOnCallPolicyWhenDeclaringIncident` du projet.

## Rétention des données

Les incidents résolus restent jusqu'à ce que quelqu'un les supprime, chacun avec sa chronologie d'état, ses notes, son fil d'activité et ses journaux de notification, si bien que la base de données d'un projet actif ne cesse de grossir. **Incidents → Paramètres → Rétention des données** (`/dashboard/{projectId}/incidents/settings/data-retention`) les supprime une fois qu'ils sont résolus depuis assez longtemps. Sa carte **Incidents résolus** demande **Supprimer après** : **Jamais**, la valeur de départ de chaque projet, ou une durée de 30 jours à 3 ans. Le choix est enregistré aussitôt, et une durée qui supprime plus qu'avant demande d'abord confirmation, avec **Supprimer les anciens incidents**. La question indique combien d'incidents partent maintenant, par exemple **Cela supprime dès maintenant 4 512 incidents.** ou **Rien n'est encore assez ancien pour être supprimé.** ; au-delà de 10 000, elle indique que la modification en supprime davantage.

Toutes les heures, chaque incident résolu depuis plus longtemps est supprimé avec tout ce qui s'y rattache : sa chronologie d'état, ses notes, son fil d'activité, ses propriétaires, ses journaux de notification et ses exécutions d'astreinte, ainsi que les fichiers joints à ses notes et à son post-mortem. Un fichier reste tant qu'autre chose l'utilise encore, comme une note d'un autre incident. Supprimer vous-même un incident emporte ces fichiers de la même façon. La durée court depuis le dernier changement d'état de l'incident : un incident ouvert pendant un an et résolu la semaine dernière reste donc toute la durée. Un épisode est supprimé une fois résolu depuis aussi longtemps, quand il ne lui reste aucun incident. Les pages de statut cessent d'afficher les incidents supprimés, rien de ce qui est supprimé ne peut être récupéré, et les numéros d'incident ne sont jamais réattribués. Un projet qui a des années d'incidents résolus rattrape son retard en quelques passages horaires.

Quelle que soit l'ancienneté de sa résolution, un incident reste :

- tant qu'il n'est pas résolu ;
- tant que **Conserver les incidents dont le post-mortem est terminé** est activé et que son post-mortem est dans l'un des **Statuts de post-mortem qui conservent un incident** : **Achevé**, sauf si vous en choisissez d'autres. Ajoutez vos propres statuts qui signifient qu'un post-mortem est rédigé, par exemple un statut **Publié** ; **Pas nécessaire** ne conserve rien, sauf si vous l'ajoutez. Cet interrupteur se trouve sur la même carte, est activé par défaut et demande confirmation avant d'être désactivé, comme le retrait d'un statut. Tant qu'il est activé, un épisode dont le post-mortem est rédigé reste aussi ;
- tant qu'il fait partie d'un épisode encore ouvert, ou résolu plus récemment que la durée choisie.

Seuls les Propriétaires du projet et les Administrateurs du projet peuvent modifier ces paramètres. Dans l'API, ce sont les champs `incidentRetentionInDays` du projet, `0` pour **Jamais**, `keepIncidentsWithCompletedPostmortem` et `keepIncidentsInPostmortemStatusIds`, les identifiants des statuts de post-mortem qui conservent un incident, vide pour le statut **Achevé**. Les alertes ont leur propre paramètre : voir [Règles et paramètres des alertes](/docs/alerts/settings#rétention-des-données).

### Une limite pour tout le serveur

Sur un serveur auto-hébergé, un administrateur principal peut soumettre tous les projets à une limite dans **Tableau de bord admin → Paramètres → Serveur → Rétention des données**. Ses cartes **Incidents résolus** et **Alertes résolues** demandent chacune **Conserver au maximum**, la durée la plus longue pendant laquelle un projet les garde, projets réglés sur **Jamais** compris, et **Les nouveaux projets suppriment après**, le point de départ d'un nouveau projet. Elles commencent à **Aucune limite** et **Jamais** : rien ne change tant qu'un administrateur principal n'a pas choisi de durée, et fixer une limite indique d'abord combien de projets elle touche. Sous une limite, **Supprimer après** affiche dans un projet la durée pendant laquelle il conserve réellement les incidents, avec **Jamais** et les durées plus longues verrouillées et une ligne comme **Votre serveur conserve les incidents résolus pendant 1 an au maximum.** Le réglage propre du projet est gardé, si bien que lever la limite le lui rend. Tant qu'un projet conserve les incidents dont le post-mortem est terminé, ils restent aussi sous la limite.

> [!NOTE]
> Sur une installation auto-hébergée, PostgreSQL réutilise l'espace laissé par les lignes supprimées, mais ne le rend pas au disque. Pour réduire la base de données après une première purge importante, exécutez `VACUUM FULL` sur les plus grosses tables pendant une fenêtre de maintenance, car il verrouille chaque table pendant qu'il la réécrit, ou utilisez `pg_repack`, qui ne le fait pas.

## Les règles qui s'exécutent à la création d'un incident

**Incidents → Règles** contient huit moteurs de règles, et **Incidents → IA → Paramètres** un de plus, sous **Plus de paramètres** : **Règles IA**. Tous font le même travail — examiner un incident au moment de sa création, et agir s'il correspond — mais ils diffèrent par ce qu'ils font et par la façon dont plusieurs règles correspondantes se départagent. Un deuxième tableau sous **Plus de paramètres**, **Règles de post-mortem**, examine plutôt un incident quand il est résolu : pour quels incidents résolus OneUptime AI rédige un post-mortem, et quels modèles le brouillon peut suivre. Voir [Post-mortems](/docs/incidents/postmortems#choisir-quels-incidents-reçoivent-un-brouillon-et-son-modèle).

```mermaid title="Les règles que traverse un nouvel incident, dans l'ordre"
flowchart TB
    created["Incident créé"] --> privacy["Règles de confidentialité : privé ou non"]
    privacy --> owner["Règles de propriétaire : ajouter des propriétaires"]
    owner --> label["Règles d'étiquettes : ajouter des étiquettes"]
    label --> oncall["Règles d'astreinte : ajouter des politiques"]
    oncall --> runbook["Règles de runbook : lancer des runbooks"]
    runbook --> execute["Les politiques d'astreinte s'exécutent"]
```

Les règles de regroupement, SLA, de rappel et les règles IA agissent aussi sur le nouvel incident, chacune de son côté : voir chaque règle ci-dessous.

- **Règles de regroupement** — regroupent les incidents liés en épisodes. Les règles sont évaluées du haut de la liste vers le bas ; faites glisser une règle pour changer sa place. Traitées en détail plus bas.
- **Règles d'astreinte** — exécutent des politiques d'astreinte pour les incidents correspondants. Traitées en détail plus bas.
- **Règles de propriétaire** — attribuent des propriétaires automatiquement.
- **Règles de runbook** — lancent un [runbook](/docs/runbooks/index) quand un incident correspond.
- **Règles IA**, sous **IA** → **Paramètres** — quels nouveaux incidents OneUptime AI examine et, tant que **Corriger automatiquement les nouveaux incidents** est activé, lesquels il corrige, et comment : en demandant avant de corriger ou non, et les runbooks que OneUptime AI peut exécuter. Sans règle, chaque nouvel incident est examiné, et corrigé tant que la correction est activée. Une règle peut aussi faire attendre OneUptime AI, et n'examiner que les incidents encore ouverts après ce nombre de minutes. Si une investigation IA est en file d'attente pour l'incident, la correction commence une fois celle-ci terminée, avec son analyse en main. Voir [AI SRE](/docs/ai/ai-sre).
- **Règles de confidentialité** — décident si un incident correspondant est privé.
- **Règles d'étiquettes** — appliquent des étiquettes automatiquement.
- **Règles SLA** — suivent les délais de réponse et de résolution. Les règles sont évaluées du haut de la liste vers le bas ; faites glisser une règle pour changer sa place.
- **Règles de rappel** — rappellent périodiquement aux propriétaires d'un incident qu'il est toujours ouvert. Les règles sont évaluées du haut de la liste vers le bas et la première règle qui correspond l'emporte ; faites glisser une règle pour changer sa place. La règle d'un incident est de nouveau appariée, et l'attente de son prochain rappel repart de zéro, quand sa gravité ou ses étiquettes changent ou que son interrupteur **Envoyer des rappels** est basculé. Enregistrer la gravité et les étiquettes qu'il a déjà — chaque enregistrement de la carte **Détails de l'incident** les envoie — laisse son prochain rappel où il était. Les alertes fonctionnent de la même façon.

> [!IMPORTANT]
> **La sémantique de l'ordre n'est pas uniforme.** Les règles de regroupement, les règles SLA et les Reminder Rules sont évaluées dans l'ordre, et leurs listes s'ordonnent par glisser-déposer : une nouvelle règle est ajoutée à la fin. Les règles d'astreinte ne le sont pas — chaque règle correspondante se déclenche. Ne supposez pas qu'un même modèle s'applique aux neuf.

Les pages **Règles d'astreinte**, **Règles de propriétaire**, **Règles d'étiquettes** et **Règles de confidentialité** ont des onglets — un onglet **Règles d'incident** et un onglet **Règles d'épisode**, chacun avec son propre tableau. Configurez l'onglet **Règles d'incident** sauf si vous visez précisément les épisodes. **Règles de regroupement**, **Règles de runbook**, **Règles IA**, **Règles SLA** et **Règles de rappel** sont des tableaux uniques.

Les règles de propriétaire, d'étiquettes et de confidentialité n'agissent que sur les incidents et les épisodes créés après l'existence de la règle. Pour appliquer l'une d'elles aux incidents déjà présents, utilisez **Exécuter maintenant** sur la ligne de la règle, sur sa propre page, ou depuis les actions groupées du tableau — voir [Exécuter des règles sur les ressources existantes](/docs/configuration/run-rules-now). Les règles d'astreinte et de runbook, les règles IA et les règles de regroupement, SLA et de rappel ne peuvent pas être exécutées sur des incidents existants.

**Une nouvelle règle démarre activée.** Créer une règle ne demande pas si elle doit être activée : elle démarre activée, exactement comme une règle créée par l'API ou Terraform, et chaque autre interrupteur du formulaire démarre comme l'API le stockerait — **Notifier les propriétaires** sur une règle de propriétaire est activé, par exemple. Pour mettre une règle en pause sans la supprimer, désactivez **Activé** dans son formulaire de modification ; la liste affiche une pastille verte **Activé** ou grise **Désactivé** pour chaque règle. Les règles de regroupement sont l'exception : leur formulaire de création affiche l'interrupteur **Activé**, déjà activé.

**Une règle ne nomme que les données de votre projet.** Les moniteurs, étiquettes, gravités, politiques d'astreinte, rôles et équipes qu'une règle choisit sont ceux de votre projet, et les personnes sont ses membres — les sélecteurs du formulaire ne proposent rien d'autre. Les règles enregistrées par l'API, Terraform ou un flux de travail y sont soumises aussi : une règle qui nomme une donnée d'un autre projet, une donnée qui n'existe pas, ou une personne qui n'est pas membre du projet est refusée, et l'erreur nomme le champ et l'identifiant. Modifier une règle ne vérifie que ce que la modification ajoute, si bien qu'une règle qui nomme une personne ayant depuis quitté le projet peut toujours être enregistrée. Quand une règle s'exécute, elle n'ajoute comme propriétaires que les équipes de votre propre projet et n'alerte que les politiques d'astreinte de votre propre projet.

### Quand les éléments auxquels une règle est limitée sont supprimés

Une règle limitée à certains éléments ne se met jamais à s'appliquer à tous parce que ces éléments sont supprimés. Quand le dernier élément de l'une de ses listes est supprimé, comme son seul moniteur, sa seule gravité ou sa seule étiquette, ou le seul runbook, dépôt de code ou serveur MCP qu'une règle d'IA peut utiliser, OneUptime désactive la règle lors de la même suppression, quel qu'en soit l'auteur. Une règle qui garde un autre élément dans la liste garde sa limite, une règle enregistrée avec la liste vide volontairement reste telle quelle, et une condition qui nomme un élément supprimé cesse simplement de lui correspondre.

La ligne de la règle indique alors **Limitée à des éléments supprimés** à côté de son statut : quelle liste a perdu quels éléments, et quand. Son formulaire de modification dit la même chose au-dessus de ce à quoi elle s'applique, et le journal d'audit enregistre le changement comme fait par l'auteur de la suppression. Pour utiliser de nouveau la règle, modifiez-la pour choisir ce à quoi elle s'applique, puis réactivez-la. La réactiver en l'état, depuis la liste ou par l'API, est refusé tant que la liste est vide ; par l'API, envoyez la liste dans la même mise à jour, vide si la règle doit s'appliquer à tous les éléments.

Une règle vidée par une suppression avant que OneUptime ne désactive ces règles reste telle quelle : rien ne la distingue d'une règle enregistrée vide volontairement. L'exception est une règle dont la liste contient encore des éléments, tous supprimés, que la mise à niveau désactive et signale de la même façon. Si vous avez supprimé des moniteurs, étiquettes ou gravités auxquels des règles étaient limitées, passez en revue les règles qui s'appliquent à tous les éléments.

## Règles d'étiquettes et de propriétaire des incidents

**Incidents → Règles → Règles d'étiquettes** attache des étiquettes aux nouveaux incidents qui correspondent, et **Règles de propriétaire** leur ajoute des utilisateurs et des équipes propriétaires. **Alertes → Règles** et **Maintenance planifiée → Règles** ont les deux mêmes pages et fonctionnent de la même façon. Créer une règle se fait en deux étapes : **Correspondance**, les conditions qu'un incident doit remplir, puis **Étiquettes** (ou **Propriétaires**), ce que la règle ajoute. Son **Nom** est rempli à partir de ce que vous choisissez jusqu'à ce que vous tapiez un nom à vous, et la **Description** facultative (et le **Notifier les propriétaires** d'une règle de propriétaire) attend sous **Plus de champs**. Les règles d'étiquettes, de propriétaire et de confidentialité peuvent aussi porter sur le **Type de moniteur** : un incident correspond quand l'un de ses moniteurs est de ce type.

**Une règle peut hériter.** Sous **Étiquettes à ajouter** (ou **Propriétaires**), la section repliée **Hériter des étiquettes** (ou **Hériter des propriétaires**) contient six interrupteurs qui transmettent aussi les étiquettes (ou les propriétaires) des moniteurs, hôtes, clusters Kubernetes, hôtes Docker, hôtes Podman et services de l'incident. Une règle qui hérite peut laisser **Étiquettes à ajouter** vide, et est alors nommée d'après ce dont elle hérite (_Hériter des étiquettes : moniteurs, hôtes_) ; une nouvelle règle qui ne nomme ni n'hérite de rien ne peut pas être enregistrée — ni depuis le formulaire, ni par l'API ou Terraform. Les règles d'épisode, dans l'onglet **Règles d'épisode**, n'ont pas d'interrupteurs d'héritage. Sur une règle de propriétaires d'incident ou d'alerte, **Hériter des propriétaires** se termine par **Équipe du créateur** : parmi les équipes qui y figurent, chacune dont fait partie la personne qui déclare l'incident ou crée l'alerte devient aussi propriétaire.

Une règle de propriétaires d'incident peut aussi appartenir à des équipes : **Équipes responsables**, sous **Plus de champs**, indique qui peut modifier ou supprimer la règle (seuls les membres de ces équipes et les Administrateurs du projet), et non qui la règle désigne comme propriétaires. Voir [Règles appartenant à des équipes](/docs/permissions/index#règles-appartenant-à-des-équipes).

**Les anciennes règles qui n'ajoutent rien** — enregistrées avant que OneUptime ne demande ce qu'elles ajoutent — peuvent toujours être renommées, désactivées ou supprimées, et la liste marque chacune **N'ajoute rien**. [Règles d'étiquettes et de propriétaires](/docs/configuration/label-and-owner-rules) détaille le formulaire étape par étape.

## Règles de regroupement des incidents

**Incidents → Règles → Règles de regroupement** (`/dashboard/{projectId}/incidents/settings/grouping-rules`) regroupe les incidents liés dans un épisode. Quand une base de données tombe et que 20 moniteurs ouvrent des incidents en cinq minutes, une règle peut placer les 20 dans un épisode que votre équipe prend en compte et résout d'un seul tenant. **Alertes → Règles → Règles de regroupement** fait de même pour les alertes.

**Partir d'un modèle.** Un projet sans règle de regroupement voit sept règles toutes prêtes à la place de la liste vide ; une fois qu'il y a des règles, **Créer à partir d'un modèle** sur la carte ouvre les mêmes sept. **Ajouter une règle** en enregistre une en un clic — activée, à la fin de la liste, et s'appliquant à chaque nouvel incident. Modifiez-la ensuite comme n'importe quelle autre règle.

| Modèle                                              | Regroupe                                                     | Fenêtre de temps |
| --------------------------------------------------- | ------------------------------------------------------------ | ---------------- |
| **Regrouper les incidents d'un même moniteur**      | Un épisode par moniteur                                      | 30 minutes       |
| **Regrouper les incidents sur la même ressource affectée** | Un épisode par ressource affectée, même d'un moniteur à l'autre | 30 minutes       |
| **Regrouper les incidents simultanés**              | Un épisode partagé, quel que soit le moniteur                | 10 minutes       |
| **Regrouper les incidents des services connectés** | Un épisode pour les services qui s'appellent entre eux sur la carte des services | 30 minutes       |
| **Regrouper les incidents par gravité**             | Un épisode par gravité                                       | 30 minutes       |
| **Regrouper les répétitions d'un même incident**    | Un épisode par titre d'incident, chiffres et casse ignorés   | 1 heure          |
| **Consolider les incidents instables** | Un épisode par moniteur avec un délai de résolution de 10 minutes et une fenêtre de réouverture de 30 minutes | 30 minutes |

**Ou répondre à deux questions.** **Créer une règle personnalisée**, ou le bouton de création de la carte, ouvre un formulaire qui démarre comme une règle opérationnelle :

- **Regroupement** — **Regrouper les incidents par** : **Moniteur**, **Ressource affectée**, **Tout ensemble**, **Services connectés**, **Gravité**, **Titre** ou **Personnalisé**. Personnalisé ajoute une étape **Regrouper par** avec les sept interrupteurs qui sous-tendent les réponses : **Regrouper par moniteur**, **Regrouper par gravité d'incident**, **Regrouper par titre d'incident**, **Regrouper par étiquettes d'incident**, **Regrouper par étiquettes de moniteur**, **Regrouper par services connectés** et **Regrouper par ressource affectée**. Les étiquettes regroupent selon leur ensemble exact. **Ne regrouper que les incidents qui arrivent rapprochés** est activé par défaut : un incident ne rejoint un épisode que s'il arrive dans la fenêtre de temps qui suit l'incident précédent de l'épisode. Désactivé, les incidents correspondants continuent de rejoindre l'épisode ouvert jusqu'à sa résolution. **Nom** suit la réponse jusqu'à ce que vous tapiez le vôtre, et **Activé** est activé.
- **Quels incidents** — **Tous les incidents**, où démarre une nouvelle règle, regroupe chaque nouvel incident. **Uniquement les incidents qui correspondent aux conditions** ouvre les conditions qui restreignent la règle.

Tout ce qu'une règle peut faire d'autre est replié sous **Plus de champs**, à la fin de l'étape **Regroupement**, en trois groupes : **Astreinte et propriété** (les politiques d'astreinte à exécuter quand la règle ouvre un épisode, **Propriétaires de l'épisode**, et les attributions de rôles d'épisode), **Cycle de vie de l'épisode** (attendre d'autres incidents avant d'ouvrir un épisode — un interrupteur avec un nombre — puis rouvrir les épisodes récemment résolus, attendre avant de résoudre un épisode, et résoudre les épisodes calmes — chacun un interrupteur avec ses minutes) et **Détails** (la description de la règle, les modèles de titre et de description d'épisode, l'affichage des épisodes sur les pages de statut, et les étiquettes d'épisode). Replié, son en-tête nomme ce qu'il contient, et chaque réglage qu'utilise une règle dit sa valeur — "Politiques d'astreinte: 2", "Rouvrir les épisodes résolus récemment: 30 minutes" — si bien que modifier une règle ne cache jamais ce qu'elle fait. L'ouvrir n'ajoute aucune étape : **Créer une règle de regroupement d'incidents** se trouve sur **Quels incidents**, la dernière étape. Le formulaire des alertes n'a pas de réglages de pages de statut ni de rôles d'épisode.

Rouvrir les épisodes récemment résolus est la seule façon pour un épisode de remonter dans sa liste d'états. Quand un incident correspondant arrive dans le nombre de minutes que fixe ce réglage, OneUptime ramène l'épisode résolu à votre état de création et y ajoute l'incident. Personne d'autre ne peut le faire : un changement d'état d'un épisode est soumis à l'ordre de vos états d'incident exactement comme celui d'un incident, qu'il vienne du tableau de bord, de Slack, de Microsoft Teams, de l'API ou de Terraform (voir [L'ordre est une vraie contrainte](/docs/incidents/states-and-severities#lordre-est-une-vraie-contrainte-pas-une-préférence-daffichage)). La réouverture ne fait pas non plus revenir en arrière les incidents de l'épisode : ceux qui sont déjà résolus le restent. Les règles de regroupement d'alertes rouvrent les épisodes d'alerte de la même façon. Un épisode rouvert exécute de nouveau ses politiques d'astreinte, comme un nouvel épisode.

**Les incidents qu'une règle ajoute sont annoncés ensemble.** Les incidents qu'une règle de regroupement ajoute à un épisode dans les 10 secondes qui suivent l'arrivée de l'un d'eux sont nommés dans une seule entrée du fil de l'épisode, datée du moment où le premier d'entre eux l'a rejoint, et cette entrée est publiée une seule fois dans le canal Slack ou Microsoft Teams de l'épisode. Une tempête de mille incidents fait un message, pas mille. Les incidents que vous ajoutez vous-même, ou par l'API ou un flux de travail, sont publiés au fur et à mesure que vous les ajoutez. Les règles de regroupement d'alertes annoncent de la même façon les alertes qu'elles ajoutent.

**Les appels d'un nouvel épisode passent en premier.** Ses règles et ses appels d'astreinte s'exécutent tout de suite, sur le serveur qui l'a ouvert. Ses canaux Slack et Microsoft Teams et son message **Épisode créé** s'exécutent ensuite, dans une tâche en arrière-plan, et chaque worker exécute un nombre fixe de ces tâches à la fois (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, 20 par défaut) : lors d'une tempête, elles attendent leur tour dans la file, et les appels d'astreinte n'y attendent jamais. Un épisode résolu avant que sa tâche ne s'exécute n'a pas de canal à lui ; son message **Épisode créé** part quand même vers les canaux que nomment vos règles. Si ce serveur s'arrête en cours de route (un déploiement ou un plantage), la tâche prend le relais environ une minute plus tard. Elle exécute chaque étape qui n'était pas terminée, et une politique qui a déjà alerté n'alerte pas de nouveau. Les épisodes d'alerte font de même.

**Services connectés** regroupe les incidents selon la [carte des services](/docs/telemetry/topology), que OneUptime dessine à partir de vos traces. Un incident rejoint un épisode ouvert de la règle quand l'un de ses services — ceux qui lui sont liés sous **Ressources affectées**, et ceux liés à ses moniteurs — est, appelle ou est appelé par un service d'un incident qui s'y trouve déjà ; les incidents d'une défaillance qui se propage à ses appelants partagent ainsi un épisode. Connecté veut dire à un appel de distance : deux services qui appellent seulement la même base de données ou la même API externe ne sont pas connectés. Un incident sans service est regroupé par son premier moniteur. La colonne **Regroupement** de la liste dit « Les incidents des services connectés partagent un même épisode ». Dans l'API et dans Terraform, c'est `groupByConnectedServices`, sur les règles de regroupement d'alertes aussi.

**Attendre d'autres incidents** garde un incident isolé hors de tout épisode. Il est désactivé tant que vous ne l'activez pas, puis demande combien : **Ouvrir un épisode dès que 3 incidents correspondants sont en cours**, de 2 à 100. Tant qu'il est activé, un incident qui ne trouve ni épisode ouvert de son groupe à rejoindre, ni épisode résolu à rouvrir, n'ouvre pas d'épisode : il attend seul et n'alerte que via ses propres politiques d'astreinte, comme un incident auquel aucune règle ne correspond. Dès que ce nombre d'incidents du groupe sont en cours, celui qui arrive compris, la règle ouvre un seul épisode avec chaque incident qui attendait et celui arrivé en dernier. L'épisode prend le titre, le moniteur et la gravité du premier d'entre eux, sa gravité monte jusqu'à la plus grave, et les incidents suivants le rejoignent comme d'habitude. Seuls les incidents encore en cours comptent, si bien qu'un moniteur qui ne cesse de tomber et de se rétablir n'ouvre jamais d'épisode à lui seul, et tant que **Ne regrouper que les incidents qui arrivent rapprochés** est activé, ils doivent aussi être arrivés dans sa fenêtre les uns par rapport aux autres. Associez-le à **Tout ensemble** pour n'ouvrir un épisode que pour une panne qui déclenche plusieurs moniteurs à la fois. Il fonctionne avec chaque réponse à **Regrouper les incidents par** : avec **Titre**, un problème obtient un épisode dès qu'il se reproduit alors que le premier est encore ouvert. La colonne **Regroupement** de la liste dit « Ouvre un épisode dès que 3 incidents correspondants sont en cours ». Dans l'API et dans Terraform, ce sont `enableMinimumIncidentCount` et `minimumIncidentCount`, et `enableMinimumAlertCount` et `minimumAlertCount` sur une règle de regroupement d'alertes.

> [!WARNING]
> Un incident qui attend n'alerte que via ses propres politiques d'astreinte. Si les **Politiques d'astreinte** de la règle sont les seules à alerter pour ces incidents, un incident isolé n'alerte personne tant qu'il n'y en a pas assez en cours.

La colonne **Regroupement** de la liste dit ce que fait chaque règle — « Un épisode par moniteur », « Les nouveaux incidents le rejoignent tant qu'ils arrivent dans les 30 minutes suivant le précédent » — avec une remarque pour chaque réglage de cycle de vie activé, pour les politiques d'astreinte qu'elle exécute et pour l'affichage des épisodes sur les pages de statut. **Critères de correspondance** montre à quels incidents elle s'applique, et **Statut** si elle est activée.

**Propriétaires de l'épisode** est un sélecteur unique pour les personnes et les équipes, ouvert avec **Ajouter un propriétaire**. Chaque personne ou équipe choisie devient propriétaire de chaque épisode qu'ouvre la règle : listée sur la page **Propriétaires** de l'épisode et notifiée comme tout autre propriétaire. Elles sont ajoutées avant que Slack et Microsoft Teams ne soient informés de l'épisode, si bien qu'une règle de notification qui porte sur le propriétaire d'un épisode publie son message de création. Seules les équipes et les membres de votre projet peuvent être choisis, et l'API refuse une règle qui nomme une équipe d'un autre projet ou une personne qui n'est pas membre. Une personne qui quitte ensuite le projet est ignorée, et une personne dont l'invitation est encore en attente devient propriétaire des épisodes ouverts après qu'elle a rejoint. Les propriétaires s'appliquent aux épisodes que la règle ouvre après l'enregistrement ; les épisodes qu'elle a ouverts avant gardent les propriétaires qu'ils ont.

:::details Règles enregistrées avec une personne assignée par défaut
Les règles enregistrées avant que le formulaire ne demande des propriétaires peuvent encore avoir une équipe et un utilisateur par défaut, que le formulaire demandait autrefois sous Default Assign To Team et Default Assign To User. Rien dans OneUptime n'affichait cette personne assignée par défaut, si bien qu'elle ne rendait personne responsable. Modifier une telle règle le signale dans l'en-tête replié de **Plus de champs** — **Personne assignée par défaut**, et une phrase en dessous qui vous demande de régler la question — et déplier le repli montre, sous **Propriétaires de l'épisode**, une ligne **Personne assignée par défaut** qui les nomme : **Ajouter comme propriétaires** en fait des propriétaires des épisodes que la règle ouvre à partir de là, et **Supprimer** abandonne l'ancien réglage. L'un comme l'autre prend effet à l'enregistrement. Tant que personne ne le fait, la règle le garde : l'API le renvoie toujours sous `defaultAssignToUser` et `defaultAssignToTeam`, et chaque nouvel épisode le porte toujours sous `assignedToUser` et `assignedToTeam` tant qu'il nomme un membre et l'une des équipes de votre projet, mais cela ne fait de personne un propriétaire et n'envoie de notification à personne.
:::

## Règles d'astreinte des incidents

**Incidents → Règles → Règles d'astreinte** (`/dashboard/{projectId}/incidents/settings/on-call-rules`) est l'endroit où vous automatisez les alertes. La carte, **Règles d'astreinte des incidents**, dit ce qu'elles font : déclencher automatiquement des politiques d'astreinte pour les incidents qui correspondent, pour intervenir ou comme observateurs tenus informés. La page a deux onglets : **Règles d'incident** et **Règles d'épisode**.

Le formulaire de création a deux étapes :

:::steps
1. **Correspondance** — **Tous les incidents**, où démarre une nouvelle règle, ou **Uniquement les incidents qui correspondent aux conditions**, qui ouvre les conditions de la règle. Chaque condition choisit un critère — **Moniteurs**, **Gravités d'incident**, **Étiquettes d'incident**, **Étiquettes du moniteur**, **Titre de l'incident**, **Description de l'incident**, **Nom du moniteur** ou **Description du moniteur** —, un opérateur et une valeur, et se lit comme une phrase : « Si **Titre de l'incident** contient `database` », « Et **Étiquettes du moniteur** contient l'un de _Production_ ».
2. **Politiques d'astreinte** — les politiques que cette règle déclenche, et le **Nom** de la règle, rempli à partir d'elles (« Alerter Platform on-call ») jusqu'à ce que vous saisissiez le vôtre ; sa **Description** attend sous **Plus de champs**. La règle démarre activée ; son formulaire de modification ajoute l'interrupteur **Activé**, et la liste affiche une pastille verte **Activé** ou grise **Désactivé** par règle.
:::

Une règle alerte dès qu'un incident lui correspond. Pour qu'elle attende plutôt les heures ouvrées, répondez **Uniquement pendant les heures ouvrées** à **Quand cette règle doit-elle alerter ?** sous **Plus de champs**. Les **Heures ouvrées** commencent du lundi au vendredi, de 09:00 à 17:00, dans votre propre fuseau horaire : choisissez d'autres jours, une autre **Heure de début** ou **Heure de fin**, ou un autre **Fuseau horaire**, et une phrase sous le choix indique ce qui se passera. Dans la liste, la règle affiche ses heures sous son nom. Un incident qui correspond en dehors de ces heures reçoit une exécution qui attend, **En attente**, et n'alerte personne ; quand les heures commencent, la politique déclenche sa première règle d'escalade et escalade comme d'habitude. Si l'incident est pris en compte ou résolu avant, personne n'est alerté. Si l'incident change pendant qu'il attend et correspond désormais à une règle qui alerte immédiatement, par exemple parce que sa gravité a été relevée, l'exécution commence aussitôt à alerter, et le fil d'activité de l'incident indique pourquoi.

Les heures ouvrées peuvent aussi exclure les jours fériés d'une équipe : choisissez un calendrier de jours fériés sous **Jours fériés**, en dessous des heures (voir [Plannings d'astreinte](/docs/on-call/schedules)), et un incident qui correspond à la règle l'un de ces jours fériés attend le jour ouvré suivant. Avec des heures ouvrées du lundi au vendredi, de 08:00 à 16:00, en Europe/Copenhagen et un calendrier qui contient le 25 décembre, un incident survenu à 17:00 le jeudi 24 décembre attend 08:00 le lundi 28 décembre pour alerter. Dans la liste, la règle indique sous son nom qu'elle n'alerte pas les jours fériés. Dans l'API, le calendrier est le `workingHoursHolidayCalendarId` de la règle.

Les heures ouvrées écrites avec l'API, Terraform ou le serveur MCP tombent les jours qu'elles nomment : les `startTime` et `endTime` de chaque plage hebdomadaire doivent tomber sur ses `startDay` et `endDay` dans le `workingHoursTimezone` de la règle, sinon l'écriture est refusée avec un `400` qui nomme la plage et donne une heure du jour nommé à envoyer. Un jour omis est déduit de son heure, et un nouveau `workingHoursTimezone` écrit sans les heures les garde sur son horloge, comme le fait le formulaire. La mise à niveau de OneUptime a déplacé chaque plage enregistrée dont les heures tombaient sur un autre jour que celui qu'elle nommait, et ne tombaient sur ce jour dans aucun fuseau horaire, vers le jour qu'elle nomme, à la même heure de la journée, et l'a indiqué dans le fil d'activité de chaque politique d'astreinte que la règle déclenche. Une plage qu'un fuseau horaire pouvait expliquer a été laissée telle quelle, alertant comme avant : la règle affiche **Heures ouvrées à vérifier** sous son nom, et son formulaire indique comment la plage a été enregistrée. Choisissez les jours voulus, puis enregistrez la règle. Il en va de même pour les règles d'alerte, d'épisode d'alerte et d'épisode d'incident.

Une règle alerte les personnes de ses politiques pour qu'elles interviennent : prendre en compte l'alerte prend en compte l'incident. Pour tenir une équipe informée pendant qu'une autre intervient, comme une équipe de supervision prévenue de chaque incident critique, répondez **Observateurs** à **Alerter les personnes de ces politiques en tant que** sous **Plus de champs**. Leur alerte précise qu'elles sont alertées comme observateurs, et la prendre en compte indique seulement qu'elles l'ont vue : l'incident n'est pas pris en compte, l'alerte de personne d'autre ne s'arrête, et personne ne devient son Responsable d'incident. Leur alerte continue jusqu'à ce que l'une d'elles réponde ou que l'incident soit résolu, et une règle Slack ou Microsoft Teams qui invite les personnes d'astreinte dans le canal de l'incident les laisse de côté. Dans la liste, la règle indique sous son nom qu'elle alerte comme observateurs. Une politique qu'une règle correspondante alerte pour intervenir et une autre comme observateurs alerte pour intervenir.

Les règles s'exécutent quand un incident est déclaré, puis de nouveau chaque fois que sa gravité ou ses étiquettes changent tant qu'il est ouvert. Quand sa gravité est relevée à un niveau auquel une règle correspond, ou qu'il reçoit une étiquette à laquelle une règle correspond, les politiques de cette règle alertent alors, pour intervenir ou comme observateurs, et le fil d'activité de l'incident indique que la règle lui correspond désormais, et pourquoi. Une politique qui a déjà alerté pour l'incident n'alerte pas de nouveau, sauf si elle alertait comme observateurs et doit maintenant intervenir. Rien n'est annulé quand l'incident ne correspond plus, et un titre, une description ou un moniteur modifié ne relance pas les règles.

Une règle peut appartenir à des équipes. **Équipes responsables**, sous **Plus de champs**, la réserve aux équipes que vous choisissez : seuls leurs membres et les Administrateurs du projet peuvent la modifier ou la supprimer, et tous les autres qui voient les règles la voient en lecture seule. Une règle qui n'appartient à aucune équipe peut être modifiée par tous ceux qui peuvent modifier les règles d'astreinte, et les règles d'épisode peuvent aussi appartenir à des équipes. Voir [Règles appartenant à des équipes](/docs/permissions/index#règles-appartenant-à-des-équipes).

### Comment se résout la correspondance

Les règles que la page applique d'elle-même méritent d'être retenues :

- Avec deux conditions ou plus, vous choisissez **Toutes requises** (chaque condition doit être vraie) ou **Au moins une requise** (une seule suffit). Une règle sans condition correspond à tous les incidents.
- Un critère de liste — **Moniteurs**, **Gravités d'incident**, **Étiquettes d'incident**, **Étiquettes du moniteur** — utilise **Contient l'un de**, **Contient tous les** ou **Ne contient aucun de** parmi les valeurs que vous choisissez.
- Un critère de texte — le titre et la description de l'incident, les noms et descriptions de ses moniteurs — utilise **Contient**, **Ne contient pas**, **Égal à**, **Différent de**, **Commence par** ou **Se termine par**, sans tenir compte de la casse, ou **Correspond au modèle** / **Ne correspond pas au modèle** pour une expression régulière insensible à la casse ou un joker `*`. Une nouvelle condition de texte démarre sur **Contient**.
- **Toutes les règles correspondantes se déclenchent.** Il n'y a ni priorité ni court-circuit.
- L'ensemble des politiques réellement exécutées est l'union des politiques de chaque règle correspondante plus toutes les politiques rattachées à l'incident à la main ou par un modèle, dédoublonnée pour que chaque politique s'exécute au plus une fois. Quand deux règles qui correspondent déclenchent la même politique, elle alerte dès que l'une d'elles le permet : immédiatement l'emporte sur les heures ouvrées.

> [!NOTE]
> La gravité est un critère de correspondance ici et nulle part ailleurs. Une gravité d'incident n'a pas de champ d'astreinte — choisir « Incident critique » n'alerte, à lui seul, personne. Si vous voulez que la gravité pilote les alertes, écrivez une règle d'astreinte qui s'appuie dessus.

## Rattacher directement des politiques d'astreinte

Les règles ne sont pas le seul chemin. Chaque incident porte sa propre liste de politiques d'astreinte, présentée comme le champ **Politique d'astreinte** à l'étape **Astreinte et rôles** de l'assistant de déclaration et à l'étape **Astreinte** d'un modèle d'incident. Sa description dit quand elles sont déclenchées : dès que l'incident est déclaré.

Quand un incident est créé, OneUptime exécute les règles d'étiquettes, puis les règles d'astreinte (qui fusionnent leurs politiques correspondantes dans la liste de l'incident), puis les règles de runbook — et si la liste obtenue n'est pas vide, chaque politique qu'elle contient est exécutée. Les exécutions se déroulent en parallèle et se règlent indépendamment, si bien que l'échec d'une politique n'arrête pas les autres. Chaque exécution est marquée avec l'incident qui l'a déclenchée et avec le type d'événement de notification « incident créé ».

Pour voir ce qui s'est passé, ouvrez l'incident et choisissez **Exécutions d'astreinte** dans son menu latéral (`/dashboard/{projectId}/incidents/{incidentId}/on-call-policy-execution-logs`).

## Piloter les incidents depuis les flux de travail

Les déclencheurs de flux de travail des incidents ne sont pas écrits à la main — OneUptime les génère à partir des modèles de données, si bien que chaque modèle de la famille des incidents reçoit les composants **À la création : X**, **À la mise à jour : X**, **À la création ou à la mise à jour : X** et **À la suppression : X**, nommés d'après le nom singulier du modèle. Les principaux sont **À la création : Incident**, **À la mise à jour : Incident**, **À la création ou à la mise à jour : Incident** et **À la suppression : Incident**. Vous les trouverez dans le panneau **Ajouter un déclencheur** à `/dashboard/{projectId}/workflows`, sous **Ressources OneUptime** → **Incident** ; les deux premiers sont aussi sous **Populaires**.

La même génération vous donne des déclencheurs pour la configuration elle-même : **À la création : État de l'incident**, **À la mise à jour : Gravité de l'incident**, **À la création : Modèle d'incident**, **À la création : Modèle de note d'incident**, **À la création : Chronologie des états de l'incident**, **À la création : Note publique de l'incident**, **À la création : Note interne de l'incident**, **À la création : Règle d'astreinte des incidents**, **À la création : Rôle d'incident**, **À la création : Membre des incidents** et d'autres. Chaque modèle reçoit aussi les composants d'action correspondants — **Trouver : Incident (un seul)**, **Créer : Incident (un seul)**, **Mettre à jour : Incident (un seul)**, **Supprimer : Incident (un seul)** et leurs équivalents sur plusieurs lignes — si bien qu'un déclencheur et une action aux noms semblables se côtoient dans la même catégorie. **À la création : Incident** lance un flux de travail ; **Créer : Incident (un seul)** ouvre un incident.

Quelques détails qui comptent quand vous les reliez :

- **À la mise à jour : X** accepte un argument facultatif **Champs à surveiller** qui restreint le déclencheur aux mises à jour qui changent des champs précis, quelle que soit leur nouvelle valeur : un interrupteur désactivé ou un champ effacé compte aussi. Un champ enregistré avec la valeur qu'il a déjà n'est pas un changement, si bien qu'un formulaire de modification qui le renvoie à chaque enregistrement ne réveille pas le flux de travail. Laissez-le vide pour déclencher à chaque changement. Si une mise à jour arrive sans trace des champs qui ont changé, le filtre est ignoré et le flux de travail s'exécute quand même.
- **À la création ou à la mise à jour : X** s'exécute une fois pour chaque nouvel enregistrement et une fois pour chaque mise à jour que son propre **Champs à surveiller** laisse passer : un seul flux de travail traite les deux. En plus de l'enregistrement, il transmet `what-happened` : `created` ou `updated`.
- **À la création : X**, **À la mise à jour : X** et **À la création ou à la mise à jour : X** acceptent un argument obligatoire **Champs à transmettre** ; **À la suppression : X** n'accepte aucun argument.
- Les quatre exposent un unique port de sortie **Succès**, et chacun accepte un argument ID pour que vous puissiez lancer le flux de travail à la main sur un enregistrement.
- Les noms viennent du nom singulier du modèle, pas du nom de sa table — c'est pourquoi vous voyez **À la création : Équipe propriétaire de l'incident** et **À la création : Utilisateur propriétaire de l'incident** plutôt que des noms calqués sur les tables.
- Il n'y a pas de déclencheurs pour les définitions de champs personnalisés d'incident. Ce modèle est le seul membre de la famille des incidents dont les flux de travail sont désactivés.

Pour construire le reste du flux de travail, voir [Créer un flux de travail](/docs/workflows/authoring) et [Variables de flux de travail](/docs/workflows/variables).

## Où lire ensuite

:::cards
- [Déclarer un incident](/docs/incidents/declaring-incidents): Où les modèles, les champs personnalisés et les rôles apparaissent au moment de déclarer.
- [États et sévérités des incidents](/docs/incidents/states-and-severities): Les pages de paramètres des états et des gravités, et ce que font les indicateurs.
- [Alertes liées](/docs/incidents/linked-alerts): Ce que font les interrupteurs d'alertes liées aux alertes d'un incident.
- [Présentation des flux de travail](/docs/workflows/index): Automatisez par-dessus les déclencheurs d'incident.
:::
