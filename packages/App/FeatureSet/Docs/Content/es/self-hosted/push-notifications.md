# Notificaciones push

OneUptime avisa a las personas en el móvil a través de la aplicación **OneUptime On-Call**, y en el navegador mediante Web Push. Los push móviles funcionan con **Expo Push**: una instancia autoalojada los envía por defecto a través del relé de push de OneUptime, así que necesita acceso de red saliente al relé y ninguna credencial propia de Expo, Apple o Google.

:::cards
- [Elige cómo se envían los push](#configuración-autoalojada): El relé de push o tu propio token de acceso de Expo.
- [Abre el cortafuegos](#acceso-de-red): Las direcciones a las que llegan tu servidor y los dispositivos de tu equipo.
- [Suena aunque esté en silencio](#alertas-críticas-de-guardia-anular-el-modo-silencio): Haz que los avisos de guardia suenen en un móvil silenciado.
- [Arregla los push que nunca llegan](#solución-de-problemas): Qué significa cada error de Expo.
- [Desactiva el push](#desactivar-el-push-en-todo-el-servidor): No envíes nada a través de Expo, el relé ni los navegadores.
- [Avisa a teléfonos sin Google](#push-en-redes-aisladas-con-unifiedpush): Con una app de push como ntfy, en tu propia red.
:::

## Cómo funciona

```mermaid title="Cómo llega un push a un móvil o a un navegador"
flowchart TB
    Server["Tu servidor<br/>de OneUptime"]
    Relay["Relé de push<br/>de OneUptime"]
    Expo["Expo Push"]
    APNs["Apple APNs"]
    FCM["Google FCM"]
    Phone["App OneUptime On-Call"]
    PushService["El servicio push<br/>del navegador"]
    Browser["Navegador"]
    Server -->|"sin EXPO_ACCESS_TOKEN"| Relay
    Server -->|"EXPO_ACCESS_TOKEN<br/>definido"| Expo
    Relay --> Expo
    Expo --> APNs
    Expo --> FCM
    APNs --> Phone
    FCM --> Phone
    Server -->|"Web Push<br/>(VAPID)"| PushService
    PushService --> Browser
```

La aplicación móvil de OneUptime registra un token de Expo Push en el backend. El backend envía las notificaciones a través del relé de push de OneUptime, o directamente a Expo cuando `EXPO_ACCESS_TOKEN` está configurado. Expo reenvía los mensajes a Apple APNs o a Google FCM para que lleguen al dispositivo.

Las notificaciones Web Push siguen usando claves VAPID y el protocolo Web Push.

## Configuración autoalojada

Con la aplicación móvil oficial y el relé predeterminado, el servidor no necesita credenciales de Expo. Para la entrega directa por Expo, configura `EXPO_ACCESS_TOKEN` con credenciales adecuadas para el proyecto de Expo de tu aplicación. Web Push necesita un par de claves VAPID, y OneUptime crea uno propio.

| Variable | Valor de Helm | Predeterminado | Qué hace |
| --- | --- | --- | --- |
| `PUSH_NOTIFICATION_RELAY_URL` | `pushNotification.relayUrl` | `https://oneuptime.com/api/notification/push-relay/send` | A dónde van los push móviles mientras `EXPO_ACCESS_TOKEN` no está definido. |
| `EXPO_ACCESS_TOKEN` | `expo.accessToken` | Vacío | Envía los push móviles directamente a Expo, con el token de tu proyecto de Expo. |
| `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED` | `pushNotification.relayServerEnabled` | Vacío | Reenvía los push móviles de otros servidores de OneUptime con el `EXPO_ACCESS_TOKEN` de este servidor. Vacío significa desactivado, salvo que `BILLING_ENABLED` sea `true`. |
| `VAPID_PUBLIC_KEY` | `vapid.publicKey` | Vacío | La mitad pública del par de claves con el que se suscriben los navegadores. |
| `VAPID_PRIVATE_KEY` | `vapid.privateKey` | Vacío | La mitad privada, que firma cada Web Push. |
| `VAPID_SUBJECT` | `vapid.subject` | Vacío | Una dirección de contacto en la que los servicios push de los navegadores pueden localizarte: una dirección `https://`, o `mailto:` y una dirección de correo electrónico. Vacío significa `https://` y tu `HOST`. |

Mientras las dos claves estén vacías, OneUptime crea el par por sí mismo: `npm start` escribe uno en `config.env`, y en cualquier otro lugar, como en Kubernetes, OneUptime crea uno en su primer arranque y lo guarda en su base de datos, con la clave privada cifrada. Para usar un par propio, define las dos claves. Conserva el par: los navegadores que se suscribieron con un par de claves dejan de recibir push cuando cambia.

:::tabs
@tab Docker Compose
```bash title="config.env"
VAPID_PUBLIC_KEY=your-public-key
VAPID_PRIVATE_KEY=your-private-key
VAPID_SUBJECT=mailto:oncall@example.com
# Leave unset to send mobile pushes through the push relay.
EXPO_ACCESS_TOKEN=
```
@tab Kubernetes
```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  privateKey: your-private-key
  subject: mailto:oncall@example.com
# Leave empty to send mobile pushes through the push relay.
expo:
  accessToken:
```

:::details Guardar la clave privada en un Secret
`vapid.privateKey` guarda la clave privada en los valores de la release, que Helm almacena con cada revisión. Para mantenerla fuera de ellos, ponla en un Secret de Kubernetes en el namespace de OneUptime, bajo `privateKey`, e indica ese Secret en su lugar:

```bash
kubectl create secret generic oneuptime-vapid \
  --namespace oneuptime \
  --from-literal=privateKey=your-private-key
```

```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  existingSecret:
    name: oneuptime-vapid
  subject: mailto:oncall@example.com
```

Establece `vapid.privateKey` o `vapid.existingSecret.name`, no ambos: el chart rechaza los dos juntos. Si tu Secret guarda la clave privada bajo otra clave, indica esa clave en `vapid.existingSecret.privateKeyKey`. La clave pública se queda en `vapid.publicKey`: todos los navegadores la reciben.
:::
:::

## Acceso de red

| Dirección | Destino | Protocolo / puerto | Cuándo se necesita |
| --- | --- | --- | --- |
| OneUptime → relé de push predeterminado | `https://oneuptime.com/api/notification/push-relay/send`, `https://oneuptime.com/api/notification/push-relay/receipts` | HTTPS / TCP 443 | Push móvil cuando `EXPO_ACCESS_TOKEN` no está definido. |
| OneUptime → Expo | `https://exp.host/--/api/v2/push/send`, `https://exp.host/--/api/v2/push/getReceipts` | HTTPS / TCP 443 | Push móvil directo cuando `EXPO_ACCESS_TOKEN` está definido. |
| OneUptime → servicio push del navegador | El endpoint HTTPS guardado en la suscripción push del navegador | HTTPS / normalmente TCP 443 | Web Push. |
| App móvil o navegador → OneUptime | Tu nombre de host de OneUptime | HTTPS / TCP 443 | Iniciar sesión, registrar el dispositivo y abrir los enlaces de las notificaciones. |
| OneUptime y los teléfonos → tu servidor de push para UnifiedPush | La dirección del servidor de push que mantienes | HTTPS o HTTP / el puerto del servidor de push | Push a teléfonos Android a través de UnifiedPush. |

Si cambias `PUSH_NOTIFICATION_RELAY_URL`, permite su nombre de host de destino y el puerto configurado. Un relé personalizado debe implementar la API de relé de OneUptime. Estos valores predeterminados y el cambio entre relé y entrega directa se definen en [la configuración de OneUptime](https://github.com/OneUptime/oneuptime/blob/main/config.example.env) y en [el servicio de push](https://github.com/OneUptime/oneuptime/blob/main/rust/crates/ou-notifications/src/push_support.rs). Las peticiones directas a Expo usan el endpoint documentado en [la guía de envío de Expo](https://docs.expo.dev/push-notifications/sending-notifications/). OneUptime lee los acuses de entrega del relé en la misma dirección, con `/receipts` en lugar de `/send`. Un relé sin esa ruta sigue entregando los push; un dispositivo cuya app se eliminó solo se detecta entonces cuando se rechaza un push posterior a él.

Un servidor de OneUptime autoalojado reenvía push de otros servidores solo con `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED=true` y un `EXPO_ACCESS_TOKEN` propio; sin este ajuste responde 404 en esa dirección. Actívalo solo en el servidor a través del cual envían tus otros servidores de OneUptime, y deja que solo esos servidores lleguen a esa dirección.

Para Web Push, permite los hosts reales de los endpoints de suscripción de los navegadores que usa tu equipo. OneUptime acepta `fcm.googleapis.com`, `android.googleapis.com`, `jmt17.google.com`, `push.services.mozilla.com`, `notify.windows.com` y `push.apple.com`, incluidos sus subdominios. Ejemplos típicos son `updates.push.services.mozilla.com` y `web.push.apple.com`. La [suscripción push del navegador](https://developer.mozilla.org/en-US/docs/Web/API/PushSubscription) aporta el destino; permitir solo Expo o el relé de OneUptime no habilita Web Push.

Permite la resolución DNS y el TLS saliente desde el proceso de OneUptime que envía las notificaciones. Su almacén de confianza debe validar el certificado del destino, y los proxies deben dejar pasar las peticiones a la API sin autenticación interactiva. Los proveedores de push no llaman a ningún webhook de tu servidor de OneUptime, así que el servidor puede seguir siendo privado si los dispositivos de los usuarios acceden a él por VPN u otra conexión privada. Un servidor sin acceso a su relé ni a los servicios push externos no puede entregar estas notificaciones.

La conectividad de los dispositivos es un requisito aparte. Los dispositivos iOS necesitan acceso a APNs, normalmente TCP 5223 con TCP 443 como alternativa; consulta [los requisitos de red actuales de Apple](https://support.apple.com/en-us/102266) para ver los rangos de destino. Los dispositivos Android necesitan acceso a FCM en TCP 5228–5230 y 443; usa [las indicaciones actuales de Google sobre hosts y cortafuegos](https://firebase.google.com/docs/cloud-messaging/network-configuration). No hace falta abrir estos puertos de los dispositivos como entrantes en OneUptime, y el flujo del servidor móvil usa el relé o Expo en lugar de conectarse directamente a APNs/FCM.

:::steps
1. Comprueba el DNS y el HTTPS desde el contenedor o pod que envía las notificaciones hasta el destino de tu modo de entrega: el relé, Expo o el servicio push de un navegador.
2. Envía una prueba desde **Ajustes de usuario > Métodos de notificación > Notificaciones push** con **Notificación de prueba**, y confirma que llega a un dispositivo registrado. Para Web Push, prueba cada navegador por separado.
3. Revisa los errores del relé, de Expo o de Web Push en los logs de OneUptime; que la API acepte el envío no confirma por sí solo la entrega en el dispositivo.
:::

Para los push móviles, OneUptime también lee el acuse de entrega de Expo unos 15 minutos después de cada push: un push que nunca llegó al dispositivo aparece entonces como no entregado en el registro de push y, en un aviso de guardia, en la cronología de guardia.

## Enviar un push de prueba

Un administrador maestro puede comprobar el push desde el lado del servidor: **Enviar push de prueba**, en **Admin Dashboard > Ajustes > Notificaciones push**, envía un push de prueba a los teléfonos y navegadores que registró, y a nadie más. Cuando no puede salir nada, dice por qué: el push está desactivado, no hay nada registrado o el servidor no tiene claves VAPID para un navegador.

## Desactivar el push en todo el servidor

Si nada puede salir de tu red a través de Expo, el relé de push o el servicio push de un navegador, un administrador maestro puede desactivar el push en **Admin Dashboard > Ajustes > Notificaciones push**: desactiva **Send push notifications** y confirma.

Mientras el push está desactivado:

- No se envía nada por push a teléfonos ni navegadores, en ningún proyecto. Tampoco a los teléfonos que reciben sus avisos a través de [UnifiedPush](#push-en-redes-aisladas-con-unifiedpush).
- No se puede registrar ningún dispositivo. La pestaña **Notificaciones push** de cada persona, en **Ajustes de usuario > Métodos de notificación**, indica que el push está desactivado, y «Cómo contactarme» no ofrece dispositivos push.
- Un aviso a través de una regla push no se envía. El registro de guardia de la persona dice `Push notification not sent: Push notifications are turned off on this server.`
- La preparación de guardia cuenta los dispositivos push como inutilizables, y la alternativa los omite. Quien tiene un dispositivo push como único método verificado aparece como inaccesible.

Para seguir llegando a las personas en su teléfono, añade un [canal personalizado](/docs/self-hosted/custom-notification-channels) para tu propia aplicación o pasarela. Cada servidor de OneUptime vuelve a leer el interruptor en los 10 segundos siguientes a un cambio. Cuando el push se vuelve a activar, los dispositivos se registran de nuevo desde la aplicación móvil la próxima vez que se inicia, o desde el navegador. Los canales personalizados de la Edición Enterprise admiten tanto webhooks HTTP como, de forma nativa, [brókeres MQTT](/docs/self-hosted/custom-notification-channels#transporte-por-bróker-mqtt) para la entrega de push móvil en redes aisladas.

## Alertas críticas de guardia (anular el modo silencio)

Por defecto, una notificación push obedece al teléfono: un móvil en silencio sigue en silencio, y No molestar retiene la notificación. Para quien está de guardia ese es el comportamiento equivocado a las 3 de la mañana, así que la aplicación móvil ofrece un ajuste por dispositivo – **Settings > Notifications > Critical On-Call Alerts** – que permite que *solo los avisos de guardia* reproduzcan un sonido a pesar de ambos.

El alcance es deliberadamente estrecho. Solo pueden hacerlo los avisos que produce una regla de notificación de guardia. Las suscripciones de propietarios, los avisos de notas publicadas, las actualizaciones de cambio de estado y las notificaciones de monitores nunca se escalan, diga lo que diga este ajuste.

```mermaid title="Cuándo un aviso de guardia suena en modo silencio"
flowchart TB
    Page["Un aviso de guardia"]
    Rule{"¿Su regla de guardia está<br/>en «Alerta crítica»?"}
    Device{"¿Critical On-Call Alerts<br/>activado en este<br/>dispositivo?"}
    OS{"¿El sistema del teléfono<br/>permite alertas críticas?"}
    Loud["Reproduce un<br/>sonido pese al<br/>modo silencio<br/>y No molestar"]
    Quiet["Se entrega en silencio,<br/>como cualquier otro push"]
    Page --> Rule
    Rule -->|"sí"| Device
    Rule -->|"no"| Quiet
    Device -->|"sí"| OS
    Device -->|"no"| Quiet
    OS -->|"sí"| Loud
    OS -->|"no"| Quiet
```

Para que un aviso anule el modo silencio deben cumplirse cuatro cosas. Si falta cualquiera de ellas, el aviso se entrega igualmente – solo que en silencio.

1. **La persona lo activó en ese dispositivo.** Se guarda por dispositivo, desactivado por defecto, en `UserPush.isCriticalAlertEnabled`. El móvil y la tableta de una misma persona son decisiones separadas. Las versiones de la app posteriores a la 1.6.0 lo vuelven a comunicar cada vez que se abren, como desactivado mientras los ajustes del propio teléfono no permitan alertas críticas, para que la lista de dispositivos muestre lo que el teléfono hará de verdad.
2. **La regla de guardia que envió el aviso lo pide.** En **Ajustes de usuario > Cómo contactarme**, cada regla que notifica a un teléfono está en «Alerta crítica», el valor predeterminado, o en «Estándar», que sigue los ajustes de sonido del teléfono – así una persona puede despertarse por un incidente crítico y recibir en silencio uno menor. Se guarda por regla en `UserNotificationRule.pushNotificationLevel`.
3. **El servidor marca el aviso como crítico.** Envía la carga de sonido crítico de APNs más `interruptionLevel: critical` para iOS, y apunta a un canal de notificación crítico para Android: `oncall_critical`, o el canal propio de la alarma elegida (ver [Elegir el sonido de alarma](#elegir-el-sonido-de-alarma)).
4. **El sistema operativo lo permite**, y ahí es donde difieren las dos plataformas.

:::tabs
@tab iOS
Las alertas críticas en iOS requieren el entitlement `com.apple.developer.usernotifications.critical-alerts`, que Apple concede por cuenta de desarrollador, bajo solicitud, a las apps que avisan a las personas de eventos urgentes. Solicítalo en [el formulario de solicitud de Critical Alerts de Apple](https://developer.apple.com/contact/request/notifications-critical-alerts-entitlement/).

La app oficial **OneUptime On-Call** de la App Store incluye el entitlement desde la **versión 1.5.0**. Las versiones anteriores no lo tienen, e iOS nunca les ofrece alertas críticas, así que actualiza la app antes de activar el ajuste.

Si compilas la app tú mismo, el entitlement es opcional. Un perfil de aprovisionamiento no puede llevar un entitlement que no se le ha concedido al equipo, y una compilación que declara uno que no puede llevar **no se puede firmar**. Solo el perfil `production` de `packages/MobileApp/eas.json` lo activa, porque Apple se lo ha concedido al equipo que publica la app oficial. Un fork que firma con su propio equipo de Apple debe quitar esa entrada `env` hasta que Apple conceda el entitlement también a ese equipo. Una vez concedido, actívalo al compilar:

```bash
EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT=true npx expo prebuild
```

o añade `EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT: "true"` al bloque `env` del perfil de compilación en `packages/MobileApp/eas.json`.

En el dispositivo, activa **Settings > Notifications > Critical On-Call Alerts** en la app y permite las alertas críticas cuando iOS lo pregunte. iOS solo añade un interruptor **Critical Alerts** para la app, en **Settings > Notifications > OneUptime On-Call** de los ajustes de iOS, después de que la app haya pedido el permiso, así que ese interruptor no está antes de que actives el ajuste en la app. Si rechazas la solicitud, puedes permitir las alertas críticas más tarde con ese interruptor en los ajustes de iOS.

En una compilación sin el entitlement, iOS no muestra ni la solicitud ni el interruptor, y la pantalla de ajustes de la app indica que esta versión de la app no puede recibir alertas críticas. No manda a la persona a buscar un interruptor que iOS no está mostrando.
@tab Android
Android no tiene un paso de aprobación del fabricante, pero la omisión de No molestar la concede el usuario en una pantalla del sistema y no mediante una solicitud dentro de la app. Cuando alguien activa el ajuste, la app le abre **Settings > Notifications > Do Not Disturb access** y lo vuelve a comprobar cuando regresa.

En las versiones posteriores a la 1.8.0, la app reproduce un aviso crítico como una **alarma**, al volumen de alarma del teléfono. Que se oiga depende de cómo se silenció el teléfono:

| El teléfono está en | La mayoría de los teléfonos Android | Teléfonos Samsung |
| --- | --- | --- |
| No molestar, o un modo que lo activa | Suena | Suena, con el teléfono en Sonido |
| Vibrar o Silencio | Suena | No suena |
| No molestar que también silencia las alarmas | Puede no sonar | Puede no sonar |

- **Samsung**: en Vibrar y en Silencio, el teléfono no reproduce ningún sonido de notificación, así que no suena ningún aviso. Para una noche tranquila, déjalo en Sonido y activa No molestar, o un modo como el de sueño.
- **No molestar** deja pasar las alarmas, salvo que alguien las haya desactivado en él. Donde están desactivadas, un aviso suena igualmente con el acceso descrito arriba, siempre que el teléfono esté en Sonido y el modo no tenga su propia lista de apps permitidas.

La pantalla de ajustes de la app indica cuándo algo del teléfono dejaría un aviso en silencio y qué hacer al respecto. Hasta la versión 1.8.0, un aviso crítico solo suena a través de No molestar, y se queda en silencio en Vibrar y en Silencio en todos los teléfonos.

No hace falta actualizar el servidor para esto. Nombra el canal de notificación `oncall_critical`, o el de la alarma elegida, como antes, y la app reproduce el aviso en el canal de alarma que mantiene para él. Android congela el sonido de un canal cuando se crea por primera vez, así que la actualización trae canales nuevos y conserva la importancia, la vibración y el sonido que alguien hubiera elegido para los antiguos.
:::

Para comprobar que funciona, envía una notificación de prueba al dispositivo desde **Ajustes de usuario > Métodos de notificación > Notificaciones push**. Si el dispositivo tiene las alertas críticas activadas, la prueba también se envía como alerta crítica – así que silencia antes el teléfono, tal como está por la noche, y oirás si un aviso real te llegaría. La misma lista muestra si cada dispositivo tiene las alertas críticas activadas y, en un teléfono que no las tiene, cómo activarlas.

### Elegir el sonido de alarma

Un aviso crítico reproduce el sonido de alerta crítica propio del teléfono, salvo que la persona elija otro. En la app, **Settings > Notifications > Alarm Sound**, que aparece en cuanto Critical On-Call Alerts está activado, ofrece cinco alarmas más fuertes pensadas para despertar: Klaxon, Siren, Digital alarm, Smoke alarm y Rising alarm, que empieza suave y no deja de subir. Cada una se puede escuchar antes de elegirla. La elección pertenece al dispositivo y se guarda en `UserPush.criticalAlertSound`, y la notificación de prueba también la reproduce.

- **iOS**: el aviso nombra el sonido, e iOS lo reproduce desde la app a pesar del modo silencio, al volumen elegido en la misma pantalla: 25 %, 50 %, 75 % o 100 %, el valor predeterminado. El volumen se guarda en `UserPush.criticalAlertVolume`.
- **Android**: cada alarma tiene su propio canal de notificación, porque Android fija el sonido de un canal cuando se crea el canal. El servidor nombra el canal de la alarma elegida (`oncall_critical_klaxon`, `oncall_critical_siren`, etc.), y el aviso suena al volumen de alarma del teléfono.

Un dispositivo mantiene el sonido del sistema hasta que ejecuta una versión de la app que ofrece la elección, así que a una app antigua nunca se le envía una alarma que no tiene.

En Android, en las versiones posteriores a la 1.8.0, **Ring Until Answered**, bajo Alarm Sound, hace que un aviso crítico siga sonando hasta que la persona lo abra o lo descarte, durante 10 minutos como máximo. Está desactivado hasta que la persona lo activa, y la elección se queda en el teléfono: el servidor envía el aviso como antes. iOS reproduce el sonido de un aviso una vez.

### Repetir un aviso hasta que se reconozca

Una regla push puede volver a enviar su aviso hasta que alguien lo reconozca. En **Ajustes de usuario > Cómo contactarme**, elige **Repetir hasta que se reconozca** al añadir una regla push, o cámbialo más tarde en la fila de la regla: cada minuto, o cada 2, 3, 5, 10, 15 o 30 minutos. El aviso se vuelve a enviar con ese intervalo, como máximo 10 veces más, y se detiene en cuanto se reconoce el incidente, la alerta o el episodio. Un aviso que sigue después de un reconocimiento, como un nuevo aviso, se repite hasta que responde alguien a quien avisó o se resuelve el incidente, la alerta o el episodio: [Cuando avisan varias políticas](/docs/on-call/policies#cuando-avisan-varias-políticas) los enumera. Se guarda por regla en `UserNotificationRule.repeatEveryMinutes`, donde 0, el valor predeterminado, envía el aviso una sola vez.

## Solución de problemas

### Las notificaciones push no llegan

- Asegúrate de que la app móvil se compiló con EAS Build (Expo Go no admite notificaciones push)
- Comprueba que el dispositivo está registrado en la tabla `UserPush` de tu base de datos
- Busca errores de la API de Expo Push en los logs del servidor de OneUptime
- Confirma que el dispositivo tiene conexión a internet activa y los permisos de notificación activados
- Revisa **Ajustes de usuario > Métodos de notificación > Notificaciones push**: un dispositivo marcado como **No recibe notificaciones** dejó de recibirlas y hay que volver a registrarlo (ver más abajo)

### No hay interruptor de Critical Alerts en los ajustes de iOS

- Actualiza OneUptime On-Call desde la App Store. Las versiones anteriores a 1.5.0 se compilaron sin el entitlement de alertas críticas de Apple, e iOS no muestra ningún interruptor Critical Alerts para ellas
- Activa **Settings > Notifications > Critical On-Call Alerts** en la app. iOS solo añade el interruptor a sus propios ajustes después de que la app haya pedido el permiso, y la app lo pide cuando se activa este ajuste
- Quitar y volver a añadir reglas de notificación de guardia o dispositivos push no cambia esto. El ajuste pertenece a la app del dispositivo, no a una regla

### Las alertas críticas no anulan el modo silencio

- Comprueba que el interruptor está activado en **ese** dispositivo – el ajuste es por dispositivo, y una reinstalación o un móvil nuevo configurado desde cero crea un nuevo registro de dispositivo (un móvil configurado a partir de una copia de seguridad del anterior se queda con el registro del móvil anterior en cuanto este deja de recibir notificaciones, con el ajuste que tenía la app)
- Comprueba la regla de guardia de esa gravedad en **Ajustes de usuario > Cómo contactarme**: una regla push en «Estándar» sigue los ajustes de sonido del teléfono, diga lo que diga el interruptor del dispositivo
- **iOS**: confirma que la compilación lleva el entitlement de alertas críticas de Apple (ver arriba) y que Critical Alerts está permitido en iOS Settings > Notifications > OneUptime On-Call
- **Android**: actualiza OneUptime On-Call. Hasta la versión 1.8.0, un aviso crítico se queda en silencio en un teléfono en vibración o en silencio, sean cuales sean los ajustes de la app
- **Samsung**: deja el teléfono en Sonido. En Vibrar y en Silencio no reproduce ningún sonido de notificación, sean cuales sean los ajustes de la app; No molestar, o un modo como el de sueño, mantiene la noche tranquila y deja sonar los avisos
- **Android**: confirma que la app tiene acceso a No molestar en Settings > Notifications > Do Not Disturb access, y que las alarmas están permitidas en No molestar y en cada modo que lo activa
- **Android**: si elegiste un sonido de alarma, su propio canal de notificación también debe tener permiso para anular No molestar; la pantalla Alarm Sound de la app indica cuándo no lo tiene
- La pantalla de ajustes indica cuál de estos falta; lee el estado actual del sistema operativo en lugar de fiarse de lo que la app pidió por última vez, y comunica al servidor lo que encuentra

### Push marcados como «no entregados»

Que Expo acepte un push no significa que haya llegado al dispositivo: Apple o Google aún pueden rechazarlo. OneUptime lee el acuse de entrega de cada push móvil unos 15 minutos después de enviarlo, a través del relé de push cuando `EXPO_ACCESS_TOKEN` no está definido. Cuando el acuse informa de un error, el registro de push y la cronología de guardia del aviso pasan de enviado a **Push notification not delivered**, con el código de error de Expo:

- `DeviceNotRegistered`: la app móvil se eliminó del dispositivo, o su token de push ya no es válido. Consulta la siguiente sección.
- `MessageRateExceeded`: se enviaron demasiadas notificaciones al dispositivo en poco tiempo. Los push posteriores a él se envían con normalidad.
- `MessageTooBig`: la notificación era más grande de lo que aceptan los servicios push. OneUptime acorta las notificaciones para que quepan, así que no debería pasar; avísanos si pasa.
- `InvalidCredentials` o `MismatchSenderId`: las credenciales de push del proyecto de Expo que envió el push no son válidas. Con `EXPO_ACCESS_TOKEN`, revisa las credenciales de push de tu proyecto de Expo; con el relé predeterminado, contacta con el soporte de OneUptime. A partir de ahí falla todo push a ese tipo de teléfono, así que el Admin Dashboard también dice que el push falla.

Cuando Expo rechaza un push de entrada, el registro de push da el motivo al momento. A través del relé de push también funciona: el relé transmite el código de error de Expo en lugar de responder con un error del servidor.

### Errores «DeviceNotRegistered» en los logs

Expo informa de `DeviceNotRegistered` cuando la app móvil se eliminó del dispositivo o el token de push del dispositivo ya no es válido. Normalmente lo indica en el acuse de entrega de un push, que OneUptime lee unos 15 minutos después del push, y a veces rechaza el push de entrada. En ambos casos, OneUptime deja de enviar a ese dispositivo. Se marca como que no recibe notificaciones en lugar de eliminarse, así que sus reglas de notificación se conservan, y el registro de push y la cronología de guardia del aviso que no llegó dicen por qué. **Ajustes de usuario > Métodos de notificación > Notificaciones push** lo muestra como **No recibe notificaciones**. Los demás dispositivos y métodos de notificación de su propietario siguen recibiendo avisos.

Para recuperar el dispositivo, abre en él la app móvil con la sesión iniciada. La app se vuelve a registrar, lo que renueva su token de push en Expo, y el dispositivo vuelve a recibir notificaciones con sus reglas. Si la app se eliminó, vuelve a instalarla e inicia sesión. Un acuse de un push enviado antes de que la app se volviera a registrar no marca el dispositivo. Cuando una app móvil actualizada se configura en un móvil nuevo a partir de una copia de seguridad del anterior, le comunica a OneUptime el token de push que tenía antes; si el dispositivo del móvil anterior ya no recibe notificaciones, el móvil nuevo se queda con él y con sus reglas.

A través del relé de push (sin `EXPO_ACCESS_TOKEN`) funciona igual: el relé informa de `DeviceNotRegistered` cuando envía un push, y lee los acuses de entrega por los que pregunta tu instancia.

Si nada de esto ayuda, escríbenos a [hello@oneuptime.com](mailto:hello@oneuptime.com) con los errores de tus logs de OneUptime.

### El Admin Dashboard dice que el push falla

El Admin Dashboard dice que el push falla cuando las notificaciones push del propio servidor dejan de salir: el relé de push, Expo Push o Web Push las rechazó o no se pudo alcanzar. También lo dice cuando un recibo de entrega indica que Apple o Google rechazaron las credenciales de push, aunque Expo siga aceptando los push. Indica desde cuándo, y qué se respondió o qué hacer. Un push que rechazó un solo dispositivo, como uno a una app desinstalada, no cuenta. En cuanto vuelve a salir un push, el push figura como en funcionamiento; tras unas credenciales rechazadas, solo cuando un recibo indica que se entregó un push a ese tipo de teléfono, iPhone o Android, unos 15 minutos después de enviarlo. Envía un push de prueba para comprobarlo.

## Push en redes aisladas con UnifiedPush

El Web Push del navegador (VAPID) sigue pasando por los servidores push en la nube de los fabricantes de navegadores (`fcm.googleapis.com`, `push.services.mozilla.com`, `web.push.apple.com` y `notify.windows.com`), así que no está aislado de la red.

Un teléfono Android sin Google Play Services, o en una red sin salida a internet, puede recibir sus avisos a través de [UnifiedPush](https://unifiedpush.org). Una app de push en el teléfono, como [ntfy](https://docs.ntfy.sh), hace el trabajo del servicio push de Google: se mantiene conectada a un servidor de push que mantienes tú, y OneUptime envía los avisos a ese servidor. El teléfono necesita una versión de OneUptime On-Call posterior a la 1.8.0.

:::steps
1. Pon en marcha un servidor de push, como un `ntfy` autoalojado, al que lleguen OneUptime y los teléfonos. Indica tu servidor de OneUptime en su `visitor-request-limit-exempt-hosts`, para que acepte muchos avisos a la vez.
2. Si el acceso a tu servidor `ntfy` está restringido, permite que cualquiera escriba en los temas que usa para UnifiedPush: `ntfy access '*' 'up*' write-only`. Añade un usuario para los teléfonos, que pueda leerlos: `ntfy user add phones` y `ntfy access phones 'up*' read-only`.
3. Si el servidor de push tiene una dirección privada, permite que OneUptime le envíe: `webhooks.allowPrivateNetwork: true` en Helm o `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` en Docker Compose. Si su certificado lo firmó tu propia autoridad de certificación, define también `ssl.trustedCaBundle` o `TRUSTED_CA_CERTIFICATES_FILE`.
4. Instala la app `ntfy` en cada teléfono y ábrela una vez. En sus ajustes, pon tu servidor como servidor predeterminado y añade el usuario si el acceso está restringido. Desactiva la optimización de batería para la app.
5. Instala OneUptime On-Call, inicia sesión y permite las notificaciones. En un teléfono sin el servicio push de Google, la app se registra sola en la app de push. Un teléfono que tiene el servicio push de Google pero no puede llegar a él necesita la app compilada sin Google: `EXPO_ANDROID_DEGOOGLED=true`, consulta `packages/MobileApp/RELEASING.md`.
6. Cierra la app y envía al teléfono una prueba con **Notificación de prueba**, en **Ajustes de usuario > Métodos de notificación > Notificaciones push**.
:::

Los avisos se ven y suenan igual que a través de Google, con alertas críticas y con botones para reconocer y escalar. Un servidor de OneUptime hasta la 19.0.0 los envía como notificaciones normales, sin los botones. Después de reiniciarse, un teléfono no recibe avisos hasta que se desbloquea por primera vez.

Cada aviso va cifrado para el teléfono al que se dirige (RFC 8291, `aes128gcm`), así que ni el servidor de push ni la app de push pueden leerlo. OneUptime no envía ninguna clave VAPID, y un servidor de push que exija una no sirve.

Si el servidor de push responde HTTP `404` o `410`, OneUptime marca el dispositivo como que no recibe notificaciones y conserva sus reglas de guardia. Si la app de push se elimina o termina el registro del teléfono, el teléfono muestra una notificación que dice que los avisos ya no le llegan y qué hacer.

En entornos que prohíben por completo los entornos de ejecución móviles multiplataforma, combina los [canales de notificación personalizados](/docs/self-hosted/custom-notification-channels#transporte-por-bróker-mqtt) de la Edición Enterprise por MQTT con la [plantilla Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion), escrita en Kotlin puro, o usa una [pasarela de SMS y llamadas](/docs/self-hosted/sms-and-call-gateway) interna.

## Próximos pasos

:::cards
- [Apps móviles](/docs/mobile-desktop-apps/index): Instala la app OneUptime On-Call e inicia sesión.
- [Solución de problemas de la app móvil](/docs/mobile-desktop-apps/faq-troubleshooting): Resuelve problemas de inicio de sesión y de notificaciones en el móvil.
- [Reglas de escalado](/docs/on-call/escalation-rules): Decide a quién se avisa y cuándo.
- [Acceso a red privada](/docs/self-hosted/private-network-access): Qué puede alcanzar tu servidor en tu propia red.
- [Métricas de entrega de notificaciones](/docs/self-hosted/notification-delivery-metrics): Contar las notificaciones push que Apple y Google aceptan y las que rechazan.
:::
