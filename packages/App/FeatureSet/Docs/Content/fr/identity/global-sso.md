# SSO global

Le SSO global permet à un **administrateur de l'instance** OneUptime (master admin) de configurer **une seule fois**, au niveau de l'instance, un fournisseur d'identité SAML 2.0 ou OpenID Connect (OIDC), puis de le relier à n'importe quel projet du serveur. Au lieu que chaque Propriétaire du projet configure son propre fournisseur d'identité, un administrateur principal en configure un qui sert toute l'instance.

> [!NOTE]
> Le SSO global, y compris l'interrupteur "Require SSO to Sign In" valable pour toute l'instance, fait partie de toutes les éditions d'OneUptime : chaque instance auto-hébergée l'a, la Community Edition comprise, et il ne nécessite aucune licence. Il relève de l'administration de l'instance et ne s'applique donc pas à OneUptime Cloud. Consultez [Édition Enterprise](/docs/self-hosted/enterprise) pour voir ce que comprend chaque édition.

:::cards
- [Configurer un fournisseur](#configurer-le-sso-global): Le créer, donner les URL d'OneUptime à votre fournisseur d'identité et le tester.
- [Connexion des utilisateurs](#connexion-des-utilisateurs): Membres existants uniquement, ou nouveaux venus ajoutés aux projets que vous attachez.
- [Imposer le SSO](#imposer-le-sso): Exiger le SSO pour un projet, ou pour toute l'instance et sa page de connexion.
- [Désactiver un fournisseur](#désactiver-ou-supprimer-un-fournisseur): Ce qui prend fin, et les modifications qu'OneUptime refuse.
:::

## SSO global et SSO de projet

|                    | SSO de projet                                        | SSO global                                            |
| ------------------ | ---------------------------------------------------- | ----------------------------------------------------- |
| Configuré par      | Propriétaire du projet ou Administrateur du projet (Paramètres du projet)  | Administrateur principal de l'instance (Admin Dashboard) |
| Portée             | Un seul projet                                       | Toute l'instance — reliable à n'importe quel projet   |
| Résultat de la connexion | Accès à ce seul projet                         | Accès à chaque projet que l'utilisateur peut atteindre |

Pour le fournisseur propre à un seul projet, consultez [SSO](/docs/identity/sso).

## Configurer le SSO global

:::steps
### Ouvrir la liste des fournisseurs

Connectez-vous en tant qu'administrateur principal et choisissez **Tableau de bord admin** dans votre menu utilisateur. Allez ensuite dans **Paramètres** > **Authentification unique**. La page liste les fournisseurs SAML de l'instance, puis ses fournisseurs OpenID Connect, et se termine par la carte **Exiger le SSO**.

### Créer le fournisseur

:::tabs
@tab SAML
- Cliquez sur **Ajouter un fournisseur SAML**.
- Saisissez un **Nom**, l'**URL de connexion** et l'**Émetteur** de votre fournisseur d'identité, puis collez le **Certificat public**. Tout le reste est prérempli sous **Plus de champs** : la **Méthode de signature** (`RSA-SHA256`), la **Méthode de hachage** (`SHA256`) et une description (`Sign in with` suivi du nom). Ces deux méthodes ne sont qu'une note pour vous : chaque réponse indique comment elle est signée, et OneUptime la vérifie avec le certificat. L'enregistrement ouvre la page du fournisseur.
@tab OpenID Connect
- Cliquez sur **Ajouter un fournisseur OIDC**.
- Saisissez un **Nom**, l'**URL de l'émetteur**, ainsi que l'**ID client** et le **Secret client** de l'application que vous avez enregistrée dans votre IdP. Coller l'URL de découverte de l'IdP dans **URL de l'émetteur** fonctionne aussi. Tout le reste est prérempli sous **Plus de champs** : l'**URL de découverte** (l'émetteur suivi de `/.well-known/openid-configuration`), les **Portées** (`openid email profile`), les noms de revendications `email` et `name`, et une description (`Sign in with` suivi du nom). Ne les modifiez que si votre IdP l'exige. L'enregistrement ouvre la page du fournisseur.
:::

### Copier les URL d'OneUptime dans votre fournisseur d'identité

:::tabs
@tab SAML
Sur la page du fournisseur, la carte **Adresses du fournisseur d'identité** affiche l'**ACS URL (Assertion Consumer Service / Reply URL)** et l'**Issuer (Entity ID)**. Collez les deux dans votre fournisseur d'identité (Okta, Microsoft Entra ID, OneLogin, JumpCloud et d'autres).
@tab OpenID Connect
Sur la page du fournisseur, la carte **URL du fournisseur d'identité** affiche la **Redirect URI (Callback URL)**. Ajoutez-la aux URI de redirection autorisées de votre fournisseur d'identité.
:::

### Activer le fournisseur

Un nouveau fournisseur est désactivé au départ. Cliquez sur **Modifier la configuration** sur la page du fournisseur et activez **Activé**.

Activer un fournisseur global l'ajoute seulement aux options d'authentification unique de la page de connexion — cela n'impose jamais le SSO et n'exclut personne ; vous pouvez donc l'activer, le tester et le désactiver sans risque si besoin. Tant que toute l'instance exige le SSO, en revanche, la page de connexion ne propose que les fournisseurs activés : testez un fournisseur avant d'exiger le SSO.

### Tester le fournisseur

Utilisez le lien de la carte **Tester ce fournisseur SSO** (**Tester ce fournisseur OIDC** pour OpenID Connect) pour effectuer une connexion complète via votre fournisseur d'identité. **Tester la connexion** dans la ligne du fournisseur sur **Authentification unique** lance la même connexion dans un nouvel onglet. Vous n'avez pas besoin d'attacher de projet au préalable : le test vous connecte aux projets dont vous faites déjà partie. Le fournisseur doit être activé pour que le lien fonctionne.
:::

## Connexion des utilisateurs

Le comportement d'un fournisseur global dépend des projets que vous lui attachez ou non :

```mermaid title="Ce que fait un fournisseur global à la connexion"
flowchart TB
    S["Quelqu'un se connecte"] --> A{"Projets attachés ?"}
    A -->|"Non"| K{"A un compte ?"}
    K -->|"Non"| R["Refusé :<br/>l'inviter d'abord"]
    K -->|"Oui"| E["Connecté à ses projets"]
    A -->|"Oui"| D{"Nouveau, inscription<br/>désactivée ?"}
    D -->|"Oui"| R
    D -->|"Non"| P["Ajouté aux<br/>projets attachés<br/>dont il ne fait<br/>pas encore partie"]
    P --> E
```

- **Aucun projet attaché (tous les projets / invitation d'abord) :** les utilisateurs peuvent se connecter avec le fournisseur et accéder à **tout projet dont ils sont déjà membres**. Les nouveaux utilisateurs ne sont **pas** créés automatiquement — un utilisateur doit d'abord être invité dans un projet. Utilisez ce mode pour un SSO à l'échelle de l'entreprise quand les appartenances sont gérées ailleurs.

- **Projets attachés (approvisionnement automatique) :** Ouvrez le fournisseur et utilisez le tableau **Projets associés** pour attacher un ou plusieurs projets, chacun avec un ensemble d'équipes par défaut. Les utilisateurs qui se connectent sont **approvisionnés automatiquement** dans ces projets et ajoutés aux équipes par défaut : une nouvelle personne lors de sa première connexion, et une personne qui a déjà un compte, par exemple un compte que vous avez créé à la main, lors de la suivante. Un projet que vous attachez commence avec son équipe des membres ; choisissez d'autres équipes si les nouveaux venus doivent commencer avec un autre accès. Un projet attaché sans équipe n'ajoute personne. Ajoutez un projet + des équipes à la fois pour construire la liste ; pour modifier un attachement, supprimez-le et ajoutez-le à nouveau.

Une personne déjà membre d'un projet attaché garde les équipes qu'elle y a.

Deux questions du fournisseur modifient ce comportement, repliées sous **Plus de champs**. Chacune part de sa première réponse :

| Question | Réponses |
| --- | --- |
| **Personnes sans compte** | **En obtiennent un à leur première connexion** : elles rejoignent les projets attachés ; si aucun n'est attaché, elles doivent d'abord être invitées. **Doivent d'abord être invitées** : les personnes doivent être invitées dans un projet avant de pouvoir se connecter avec ce fournisseur, même si des projets sont attachés. |
| **Où cette connexion compte comme SSO** | **Tous les projets** : les projets qui exigent le SSO acceptent une connexion avec ce fournisseur. **Uniquement les projets attachés** : se connecter avec ce fournisseur ne satisfait l'exigence de SSO que dans les projets qui lui sont attachés ; des personnes déjà connectées peuvent donc perdre l'accès à d'autres projets. |

Avec **Tous les projets**, la connexion avec le fournisseur satisfait l'exigence de SSO dans chaque projet dont la personne fait partie, et les projets attachés décident seulement où les nouveaux venus sont ajoutés : aucune des deux réponses n'ajoute qui que ce soit à un projet. Tant qu'aucun projet avec des équipes n'est attaché, la page du fournisseur indique sous **Personnes sans compte** que les nouvelles personnes ne peuvent pas encore se connecter.

## Adresses e-mail que votre fournisseur d'identité n'a pas vérifiées

Un fournisseur OpenID Connect global trouve le compte qu'il connecte grâce à l'adresse e-mail qu'il envoie, comme le fournisseur d'un projet, et les comptes des administrateurs principaux sont trouvés de la même façon. Il ne connecte donc personne avec une adresse que le fournisseur dit ne pas avoir vérifiée, avec une revendication `email_verified` à `false` ou à une valeur qui n'est ni true ni false. Sinon, quelqu'un pourrait mettre l'adresse d'un administrateur principal sur son compte chez le fournisseur et se connecter à toute l'instance à sa place. Un fournisseur qui envoie `email_verified` à `true`, ou n'en envoie pas, comme Microsoft Entra ID, connecte les personnes comme avant.

Par authentik 2025.10 et versions ultérieures, personne ne se connecte tant que vous n'avez pas modifié son mappage de portée `email`, et par Keycloak, personne dont il n'a pas vérifié l'adresse. Ce qu'il faut y changer, ce qui se connecte encore et ce que voit la personne se trouvent sur la page [SSO](/docs/identity/sso#adresses-e-mail-que-votre-fournisseur-didentité-na-pas-vérifiées). Les administrateurs principaux qui ont un mot de passe peuvent se connecter avec en attendant, à `/accounts/admin-login` tant que toute l'instance exige le SSO.

## Se déconnecter aussi du fournisseur d'identité

Se déconnecter de OneUptime laisse la personne connectée chez le fournisseur d'identité : sur un ordinateur partagé, la personne suivante qui se connecte avec ce fournisseur entre donc à la place de celle qui est partie. Sur un fournisseur SAML ou OpenID Connect, cliquez sur **Modifier la configuration** et activez **Se déconnecter aussi du fournisseur d'identité** sous **Plus de champs** : une déconnexion de OneUptime met alors aussi fin à la session chez le fournisseur, et le fournisseur renvoie le navigateur vers OneUptime. C'est désactivé par défaut, car sur un ordinateur portable personnel cela déconnecterait aussi la personne de toutes les autres applications qui utilisent le fournisseur.

:::tabs
@tab SAML
Saisissez l'URL de déconnexion de votre fournisseur d'identité comme **URL de déconnexion**, sous **Plus de champs** : sans elle, l'option ne peut pas être activée. Donnez ensuite à votre fournisseur d'identité la **Single Logout URL** qu'affiche la carte **Adresses du fournisseur d'identité**, ainsi que le certificat avec lequel OneUptime signe ses demandes de déconnexion, via **Télécharger le certificat de signature** sur la même carte. Quand la personne se déconnecte chez le fournisseur d'identité, ou d'une autre application qui l'utilise, un fournisseur d'identité qui envoie des demandes de déconnexion à ses applications la déconnecte aussi de OneUptime.
@tab OpenID Connect
Enregistrez l'URI de redirection après déconnexion qu'affiche la carte **URL du fournisseur d'identité** auprès de votre fournisseur, comme post-logout redirect URI autorisée. Un fournisseur dont le document de découverte ne nomme aucun `end_session_endpoint`, comme Google, ne peut pas l'activer.
:::

L'emplacement de ces réglages chez Okta, Microsoft Entra ID, Auth0 et Keycloak est indiqué sur la page [SSO](/docs/identity/sso).

## Se reconnecter pour confirmer que c'est bien vous

Quelqu'un qui se connecte uniquement par un fournisseur global confirme que c'est bien lui avec **Se reconnecter** avant de modifier sa façon de se connecter ou de supprimer son compte : OneUptime le renvoie au fournisseur avec `ForceAuthn="true"` pour SAML, ou `prompt=login` et `max_age=0` pour OpenID Connect (seulement `prompt=login` pour Microsoft Entra ID), et ne le compte que lorsque le fournisseur indique, dans `AuthnInstant` ou `auth_time`, qu'il s'est connecté à ce moment-là ou après. Ajouter, modifier ou supprimer un fournisseur global vous demande d'abord de [confirmer que c'est bien vous](/docs/introduction/your-account#confirmer-que-cest-bien-vous).

Les réglages à faire dans Okta, Microsoft Entra ID, Keycloak et Google Workspace sont indiqués sur la page [SSO](/docs/identity/sso#se-reconnecter-pour-confirmer-que-cest-bien-vous).

## Imposer le SSO

Configurer un fournisseur global n'oblige personne à l'utiliser ; la connexion par mot de passe fonctionne toujours. Toutefois, sur un serveur qui ne peut pas envoyer d'e-mails, la première connexion d'une personne avec le fournisseur supprime le mot de passe, les clés d'accès, l'authentification à deux facteurs et les clients MCP connectés de son compte, et le déconnecte partout ailleurs, car quelqu'un d'autre a pu les configurer. Il en va de même pour un compte créé par le SSO propre à un projet. Pour exiger le SSO, activez l'exigence pour un projet ou pour toute l'instance :

- **Par projet :** un projet peut exiger le SSO, et éventuellement un fournisseur *précis* (de projet ou global). Si **Gérer la connexion avec le SSO** est aussi activé, les personnes dont tous les projets gèrent ainsi la connexion n'obtiennent dans OneUptime ni mot de passe, ni clé d'accès, ni authentification à deux facteurs. Consultez [Exiger le SSO pour votre projet](/docs/identity/sso#exiger-le-sso-pour-votre-projet).
- **Pour toute l'instance :** la carte **Exiger le SSO** en bas de **Admin** > **Paramètres** > **Authentification unique** comporte un interrupteur **Exiger le SSO pour la connexion** qui impose le SSO à chaque utilisateur de l'instance. Il demande une confirmation avant de s'activer et enregistre dès que vous confirmez. Les administrateurs principaux en restent exemptés pour ne jamais être exclus. Sur un serveur qui ne peut pas envoyer d'e-mails, toute personne devenue administrateur principal après son inscription devrait définir un nouveau mot de passe après sa première connexion avec le fournisseur, qui supprime celui qu'elle avait.

Tant que toute l'instance exige le SSO :

- La page de connexion ne propose que le SSO : un bouton pour chaque fournisseur global activé, et ni mot de passe, ni clé d'accès, ni lien envoyé par e-mail, ni connexion Google ou Microsoft, ni inscription. Elle ne garde la recherche par e-mail, qui trouve le fournisseur propre d'un projet, que tant qu'un projet en a un.
- OneUptime refuse un mot de passe, une clé d'accès, un lien envoyé par e-mail, une connexion Google ou Microsoft et une inscription avec "This server requires single sign-on (SSO). Sign in with SSO instead." Seuls le mot de passe ou la clé d'accès d'un administrateur principal le connectent encore. On obtient son compte en se connectant avec le SSO ou par une invitation.
- Les personnes qui ne sont pas administrateurs principaux ne peuvent définir ni mot de passe, ni clé d'accès, ni clé de sécurité, ni application d'authentification, ni codes de secours, ni authentification à deux facteurs, et une réinitialisation du mot de passe ne leur envoie aucun lien. Leur **Profil utilisateur** n'a pas de section **Sécurité**, et sa **Vue d'ensemble** nomme les fournisseurs avec lesquels elles se connectent. Ce qu'elles ont configuré avant reste enregistré mais inutilisé, jusqu'à ce que l'exigence soit désactivée.
- La carte **Exiger le SSO** indique combien d'entre elles ont encore un mot de passe ou une authentification à deux facteurs enregistrés, qui les connecteraient de nouveau si le SSO cessait d'être exigé. **Effacer les paramètres de connexion** supprime leurs mots de passe, clés d'accès, clés de sécurité, applications d'authentification et codes de secours, désactive l'authentification à deux facteurs et met fin aux sessions qu'elles ont ouvertes sans SSO, après confirmation. C'est irréversible, les administrateurs principaux gardent les leurs, les projets de chaque personne l'enregistrent dans leurs journaux d'audit, et chaque personne reçoit un e-mail indiquant ce qui a été supprimé et comment elle se connecte désormais. Effacer vous demande d'abord de [confirmer que c'est bien vous](/docs/introduction/your-account#confirmer-que-cest-bien-vous).
- Sur la page **Authentification** d'une personne dans **Utilisateurs**, **Effacer les paramètres de connexion** fait de même pour cette seule personne, et **Définir le mot de passe** et **Envoyer un lien de réinitialisation** indiquent qu'un mot de passe ne la connectera pas. Vous ne pouvez pas y effacer les vôtres, et effacer ceux d'un autre administrateur principal vous demande de confirmer qu'il en est un.
- Une personne déjà connectée avec un mot de passe se connecte avec le SSO pour ouvrir un projet. Elle arrive sur la page d'authentification unique du projet, qui propose les fournisseurs propres du projet et les fournisseurs globaux qui y connectent. La carte **Exiger le SSO** indique combien de personnes sont encore connectées sans SSO, et **Les déconnecter** met fin à leurs sessions sur tous les appareils à la fois. Les administrateurs principaux restent connectés.
- Les administrateurs principaux se connectent avec leur mot de passe à `/accounts/admin-login`, une adresse vers laquelle la page de connexion ne renvoie pas. La carte **Exiger le SSO** affiche l'adresse complète sous l'interrupteur, en tant que **Connexion des administrateurs principaux** : conservez-la, pour désactiver l'exigence si votre fournisseur d'identité cesse de fonctionner.

Activer **Exiger le SSO pour la connexion** nécessite un fournisseur SSO qui connecte des personnes, pour que personne ne soit exclu :

- Pour toute l'instance, chaque projet qui n'exige pas lui-même le SSO en a besoin d'un : l'un de ses propres fournisseurs SAML ou OIDC activé, ou un fournisseur global activé qui connecte des personnes à ce projet. Tant qu'un projet n'en a aucun, l'activation de l'interrupteur est refusée, et le message nomme les projets (ou, s'ils sont nombreux, les premiers et leur nombre). Activez d'abord un fournisseur global, ou un fournisseur dans ces projets. Un projet qui exige un fournisseur précis a besoin de celui-là : tant qu'il est désactivé, supprimé ou qu'il ne connecte personne à ce projet, le message nomme ce projet à part — activez d'abord ce fournisseur, ou exigez-en un autre dans ce projet.
- Pour un projet, la même chose est demandée à ce projet, et au fournisseur qu'il exige s'il en exige un.
- Un enregistrement qui envoie **Exiger le SSO pour la connexion** activé alors qu'il l'est déjà — avec d'autres paramètres ou depuis l'API — est vérifié de la même façon, pour l'instance comme pour un projet, tout comme un enregistrement qui nomme le fournisseur déjà exigé par un projet.
- Pour un nouveau projet, qui n'a pas encore de fournisseur à lui : tant que l'instance exige le SSO, créer un projet nécessite un fournisseur global activé qui connecte des personnes à tous les projets, sinon personne, pas même la personne qui l'a créé, ne pourrait l'ouvrir. Sans lui, la création d'un projet est refusée, et le message demande à un administrateur du serveur d'en activer un. Les administrateurs principaux peuvent toujours créer des projets. Un projet créé avec **Exiger le SSO pour la connexion** déjà activé a besoin de la même chose, quel que soit son créateur.

Le désactiver n'est jamais refusé.

## Désactiver ou supprimer un fournisseur

Désactiver un fournisseur global, le supprimer ou le restreindre à ses projets attachés met fin aux connexions qu'il a accordées là où il ne connecte plus personne. Là où le SSO est exigé, les personnes qui se sont connectées avec lui doivent se reconnecter avec le SSO à leur prochaine requête, les pages qu'elles ont ouvertes cessent aussitôt de recevoir les mises à jour en direct, et un client MCP qu'une personne a connecté après s'être connectée avec lui cesse de fonctionner dans le projet.

Réactiver le fournisseur ne rétablit pas ces connexions : les personnes se reconnectent avec lui. Un fournisseur déjà désactivé au moment de votre mise à niveau compte comme désactivé lors de la mise à niveau.

Un nouveau certificat ou secret client, d'autres URL ou un nouveau nom laissent tout le monde connecté.

### Chaque projet qui exige le SSO garde un moyen d'entrer

Un projet qui exige le SSO, lui-même ou parce que toute l'instance l'exige, garde toujours un fournisseur avec lequel les personnes peuvent s'y connecter. Ces modifications sont donc refusées tant qu'elles laisseraient un tel projet sans aucun fournisseur, ou lui retireraient le fournisseur qu'il exige :

- désactiver un fournisseur global, le supprimer ou le restreindre à ses projets attachés ;
- pour un fournisseur restreint à ses projets attachés : attacher son premier projet (jusque-là, il connecte des personnes à tous les projets), désactiver un attachement, le déplacer vers un autre projet ou fournisseur, ou le retirer.

Le message nomme les projets, ou les premiers d'entre eux et leur nombre. Activez d'abord un autre fournisseur pour eux, l'un des leurs ou un fournisseur global, ou désactivez-y **Exiger le SSO pour la connexion**. Un projet qui exige ce fournisseur précis est nommé à part : exigez-y d'abord un autre fournisseur, ou désactivez **Exiger le SSO pour la connexion**.

Les modifications qui permettent à un fournisseur de connecter plus de personnes — l'activer, activer un attachement, lever la restriction — ne sont jamais refusées. Elles atteignent immédiatement tous les serveurs d'application, comme la désactivation de **Exiger le SSO pour la connexion** : les personnes peuvent se connecter avec le fournisseur tout de suite. Ce n'est que si une autre modification du même fournisseur est enregistrée au même instant qu'un serveur d'application peut mettre jusqu'à une minute à suivre.

Deux modifications de qui peut se connecter sont vérifiées l'une après l'autre. Si une autre est enregistrée au même moment et prend plus de temps que d'habitude — l'activation de **Exiger le SSO pour la connexion** pour toute l'instance lit chaque projet —, une modification est refusée avec "Another change to who can sign in with SSO is being saved. Try again in a moment." : enregistrez-la de nouveau. Un projet créé à ce moment-là attend lui aussi la modification, et s'il attend trop longtemps, il est refusé avec "The server's SSO settings are being changed. Create the project again in a moment."

## Dépannage

:::details "You must be invited to a project on this OneUptime instance before you can sign in with SSO"
La personne n'a pas encore de compte OneUptime, et le fournisseur n'en crée pas : soit aucun projet avec des équipes ne lui est attaché, soit **Personnes sans compte** est réglé sur **Doivent d'abord être invitées**. Invitez-la dans un projet, ou attachez au fournisseur un projet, avec les équipes qu'elle rejoint. Le journal du serveur indique de quel cas il s'agit, sans nommer la personne.
:::

:::details "This SSO provider does not grant access to any project you are a member of"
**Où cette connexion compte comme SSO** est réglé sur **Uniquement les projets attachés**, et la personne n'est membre d'aucun projet attaché au fournisseur. Attachez l'un de ses projets, ou ajoutez-la à un projet attaché.
:::

:::details "You are not a member of any project on this OneUptime instance"
La personne a un compte mais n'appartient à aucun projet, et le fournisseur n'a rien où l'ajouter. Invitez-la dans un projet, ou attachez au fournisseur un projet avec des équipes par défaut.
:::

:::details "Issuer URL does not match"
Pour un fournisseur SAML, l'émetteur figurant dans la réponse de votre fournisseur d'identité n'est pas l'**Émetteur** enregistré sur le fournisseur. Copiez-le de nouveau depuis votre fournisseur d'identité ; les deux doivent correspondre exactement.
:::

:::details "SAML Audience does not match"
Pour un fournisseur SAML, la réponse a été créée pour une autre application : son audience n'est pas l'**Issuer (Entity ID)** du fournisseur. Dans votre fournisseur d'identité, définissez l'entity ID de l'application sur l'**Issuer (Entity ID)** affiché sur la page du fournisseur. "SAML Recipient does not match" et "SAML Destination does not match" signifient la même chose pour sa reply URL : définissez-la sur l'**ACS URL (Assertion Consumer Service / Reply URL)**.
:::

:::details "SAML response was already used"
Chaque réponse de votre fournisseur d'identité ne connecte qu'une seule fois, et seulement dans les minutes qui suivent son émission : ensuite, elle est refusée avec "SAML response has expired". Connectez-vous de nouveau. Si les réponses continuent d'expirer, vérifiez les horloges de ce serveur et de votre fournisseur d'identité.
:::

:::details "Your identity provider did not confirm your email address."
Le fournisseur OpenID Connect a envoyé `email_verified` à `false`, ou à une valeur qui n'est ni true ni false, donc OneUptime n'a connecté personne, pas même un administrateur principal. Faites vérifier l'adresse chez votre fournisseur d'identité, ou marquez-la comme vérifiée chez lui, puis reconnectez-vous. Voir [Adresses e-mail que votre fournisseur d'identité n'a pas vérifiées](#adresses-e-mail-que-votre-fournisseur-didentité-na-pas-vérifiées).
:::

:::details "This server requires single sign-on (SSO). Sign in with SSO instead."
Toute l'instance exige le SSO, et il s'agissait d'une connexion avec un mot de passe, une clé d'accès, un lien envoyé par e-mail, Google ou Microsoft, ou d'une inscription. Connectez-vous plutôt avec l'un des boutons SSO de la page de connexion. Un administrateur principal se connecte avec son mot de passe à `/accounts/admin-login` ; pour que tout le monde puisse de nouveau se connecter avec un mot de passe, il désactive **Exiger le SSO pour la connexion** sur **Authentification unique**.
:::

## Étapes suivantes

:::cards
- [SSO](/docs/identity/sso): Configurer le fournisseur SAML ou OIDC propre à un projet.
- [SCIM](/docs/identity/scim): Laisser votre fournisseur d'identité ajouter et retirer des personnes automatiquement.
- [Utilisateurs, équipes et autorisations](/docs/permissions/index): Ce que les équipes rejointes par les nouveaux venus leur permettent de faire.
- [Aide et support](/docs/self-hosted/help-and-support): Dire aux personnes qui ont besoin d'une invitation à qui la demander.
:::
