# Registros de notificación

Los registros de notificación listan cada mensaje que OneUptime envió para tu proyecto, una pestaña por canal, y qué fue de cada uno: si salió, si llegó y, si no, por qué. Ábrelos en **Ajustes del proyecto → Notificaciones → Registros de notificación**, o en **Registros de notificación** de un incidente, una alerta, un evento de mantenimiento, una página de estado o una política de guardia, para ver lo que se envió sobre ellos. En el mensaje de un aviso, `[link]` ocupa el lugar de los enlaces que lo reconocen y lo escalan, que son solo para la persona a la que se envió.

:::cards
- [Cómo leer un estado](#cómo-leer-un-estado): Su color dice dónde está el mensaje, y al señalarlo dice qué significa.
- [SMS](#sms): Enviando, luego Enviado, luego Entregados, según informa el operador.
- [Llamadas](#llamadas): Llamando, y luego cómo terminó la llamada.
- [WhatsApp y Telegram](#whatsapp-y-telegram): Lo que informa cada aplicación después de aceptar un mensaje.
- [Correo, push, webhooks y espacios de trabajo](#correo-push-webhooks-y-espacios-de-trabajo): Éxito, o Error y el motivo, y si un correo rebotó.
- [Cuando un SMS se queda en Enviado](#cuando-un-sms-se-queda-en-enviado): Operadores que nunca responden, e informes que nunca llegan.
:::

## Cómo leer un estado

Cada estado es una etiqueta cuyo color dice dónde está el mensaje:

| Color | Dónde está el mensaje |
| --- | --- |
| Gris | Entregado al proveedor, o retenido para un resumen, y todavía no ha vuelto nada, como **Enviando**. |
| Azul | El proveedor lo tiene, y aún tiene que decir cómo terminó, como **Enviado** en un SMS o **Llamando** en una llamada. |
| Verde | Llegó a la persona, como **Entregados**, o este es el último estado que tendrá. |
| Amarillo | Llegó al teléfono y nadie contestó, como **Llamada perdida**, salió con una advertencia, o se retuvo y después no hizo falta. |
| Rojo | No llegó a la persona, como **No entregado**, **Fallido**, **Error** o **Saldo insuficiente**. |

Señala un estado, tócalo o llega a él con la tecla Tab, y dirá qué significa y qué viene después. **Ver mensaje de estado**, en el menú de la fila, muestra lo que respondió el proveedor, como el ID del mensaje o por qué falló. El filtro **Estado** de cada pestaña lista todos los estados que puede mostrar la pestaña, en el orden en que un mensaje pasa por ellos. Las pestañas de SMS, llamadas, WhatsApp, Telegram y webhooks también pueden mostrar una columna **Intentos**: cuántos intentos hicieron falta para entregar el mensaje. Un intento que nunca llegó al proveedor, porque su nombre no se resolvió o porque rechazó la conexión, se repite uno o dos segundos después. Un intento que puede haber llegado no se repite nunca, así que ningún mensaje se envía dos veces.

La tarjeta **A quién se avisó**, en la vista general de un incidente o una alerta, el resultado de un aviso de prueba y tus **Registros de guardia** muestran el estado de cada mensaje de la misma manera y con los mismos colores: una llamada que aún está sonando aparece también allí como **Llamando**, nunca como **Enviado**, un SMS que su operador entregó aparece como **Entregados**, y un mensaje de WhatsApp que se abrió aparece como **Leído**. Debajo de un mensaje que falló o no se contestó, la tarjeta «A quién se avisó» y el resultado de un aviso de prueba dicen por qué en tu idioma: qué significa su código de error y qué hacer, con el código enlazado a la página de Twilio, o cómo terminó la llamada.

## SMS

```mermaid title="Los estados de un SMS, de OneUptime al teléfono"
flowchart TB
    sending["Enviando:<br/>de camino<br/>al operador"] --> sent["Enviado:<br/>lo tiene el operador"]
    sent --> delivered["Entregados:<br/>llegó al teléfono"]
    sent --> undelivered["No entregado:<br/>el operador no<br/>pudo entregarlo"]
    sending --> failed["Fallido:<br/>no se pudo<br/>enviar"]
```

| Estado | Qué significa |
| --- | --- |
| **Enviando** | OneUptime entregó el SMS a Twilio, que lo está pasando al operador. |
| **Enviado** | El operador aceptó el SMS. Pasa a **Entregados** o **No entregado** en cuanto el operador responde. |
| **Entregados** | El operador confirmó que el SMS llegó al teléfono. Es el último estado de un SMS que llegó. |
| **No entregado** | El operador no pudo entregarlo. **Código de error** indica por qué y qué significa el código. |
| **Fallido** | Twilio no pudo enviarlo. **Código de error** indica por qué. |
| **Error** | No se envió, por ejemplo porque los SMS están desactivados en el proyecto, o Twilio rechazó el número. **Ver mensaje de estado** indica por qué. |
| **Saldo insuficiente** | No se envió: el saldo del proyecto no alcanzaba para pagarlo. |
| **Éxito** | Se envió antes de que OneUptime hiciera seguimiento de la entrega, y Twilio lo aceptó. |
| **Retenido** | La persona había alcanzado el [límite](/docs/on-call/policies#limitar-los-sms-y-las-llamadas-en-una-tormenta-de-alertas) del proyecto, así que no se envió por separado. En lugar de todos los retenidos sale un solo resumen: **Ver mensaje de estado** indica cuándo. |
| **Enviado en un resumen** | Se retuvo, y un solo resumen informó a la persona de todos los retenidos. **Ver mensaje de estado** indica cuándo. |
| **Omitido** | Se retuvo, y ningún resumen tuvo que informar de ello: ya nadie lo necesitaba, o en su lugar salió el propio aviso. |

Un SMS que aceptó la pasarela de SMS y llamadas del propio servidor se queda en **Enviado**, en verde: la pasarela no informa de la entrega, así que ese es su último estado.

Twilio informa a OneUptime de cada cambio en cuanto ocurre, firmado con el token de autenticación de la cuenta desde la que salió el SMS, y OneUptime rechaza cualquier informe que no sea de Twilio. Para ello, Twilio debe poder llegar a tu servidor: consulta [Integración de Twilio](/docs/self-hosted/twilio-integration).

### Códigos de error

Cada código en **Código de error** abre la página de Twilio sobre ese código, que enumera lo que puede causarlo. Debajo de los códigos con los que un SMS falla más a menudo, el registro dice en una línea qué significan, y la tarjeta «A quién se avisó» y el resultado de un aviso de prueba dicen también qué hacer:

| Código | Qué significa | Qué hacer |
| --- | --- | --- |
| `20003` | Twilio no aceptó las credenciales de la cuenta. | Comprueba el SID de cuenta y el token de autenticación de la cuenta de Twilio usada para el envío. |
| `21211` | El número no es un número de teléfono válido. | Comprueba el número, con su prefijo de país, en los métodos de notificación del destinatario. |
| `21408` | La cuenta de Twilio no tiene permiso para enviar SMS a este país. | Permite los SMS a este país en los permisos geográficos de la cuenta de Twilio. |
| `21606` | El número de origen no puede enviar SMS para esta cuenta de Twilio. | Envía desde un número de la cuenta de Twilio que pueda enviar SMS. |
| `21608` | Una cuenta de prueba de Twilio solo puede enviar a números verificados en ella. | Verifica el número en la cuenta de Twilio o actualiza la cuenta. |
| `21610` | El destinatario respondió STOP, así que Twilio ya no le envía SMS desde este número. | El destinatario puede responder START al número de origen para volver a recibir SMS de él. |
| `21612` | El número de origen no puede llegar a este número. | Envía desde un número que pueda llegar a este, como uno del mismo país. |
| `21614` | El número no es un número móvil, sino, por ejemplo, un teléfono fijo. | Usa un número móvil para los SMS o llama al destinatario por teléfono. |
| `30001` | Se enviaron demasiados SMS a la vez y la cola de Twilio se desbordó. | Vuelve a intentarlo en un momento o envía menos SMS a la vez. |
| `30002` | La cuenta de Twilio se suspendió antes de que saliera el SMS. | Pide a Twilio que restablezca la cuenta. |
| `30003` | El teléfono está apagado o fuera de cobertura. | Contacta con el destinatario de otra forma o vuelve a intentarlo cuando se encienda el teléfono. |
| `30004` | El número tiene bloqueada la recepción del SMS. | Pide al destinatario que desbloquee el número de origen o contacta con él de otra forma. |
| `30005` | El número es desconocido y puede que ya no exista. | Comprueba el número en los métodos de notificación del destinatario. |
| `30006` | El número no puede recibir SMS, por ejemplo porque es un teléfono fijo. | Usa un número móvil para los SMS o llama al destinatario por teléfono. |
| `30007` | Twilio o el operador filtró el SMS como spam. | Registra el número de origen en Twilio para el país de destino, para que los operadores confíen en él. |
| `30008` | El operador no pudo entregar el SMS y no dijo por qué. | Vuelve a intentarlo. Si sigue fallando, contacta con el soporte de Twilio. |
| `30032` | El número gratuito de origen aún no está verificado. | Verifica el número gratuito en la consola de Twilio. |
| `30034` | El número de origen no está registrado para A2P 10DLC, que exigen los operadores de EE. UU. | Registra el número de origen para A2P 10DLC en la consola de Twilio. |

Un código que no es de Twilio, como el estado HTTP con el que respondió tu pasarela de SMS y llamadas, se muestra tal cual.

## Llamadas

| Estado | Qué significa |
| --- | --- |
| **Llamando** | El proveedor realizó la llamada. Cambia en cuanto el proveedor informa de cómo terminó la llamada. |
| **Éxito** | Se contestó la llamada, y **Ver mensaje de estado** indica cuánto duró. Una llamada que aceptó la pasarela de SMS y llamadas del propio servidor queda en **Éxito** en cuanto la pasarela la acepta, salvo que la pasarela informe de cómo terminan las llamadas. |
| **Llamada perdida** | La llamada sonó sin respuesta: nadie contestó. |
| **Ocupado** | La línea estaba ocupada, o se rechazó la llamada. |
| **Buzón de voz** | El buzón de voz contestó una llamada de guardia. **Ver mensaje de estado** indica si se dejó un mensaje. |
| **Error** | No se pudo hacer ni conectar la llamada. |
| **Saldo insuficiente** | No se hizo: el saldo del proyecto no alcanzaba para pagarla. |
| **Retenido** | La persona había alcanzado el [límite](/docs/on-call/policies#limitar-los-sms-y-las-llamadas-en-una-tormenta-de-alertas) del proyecto, así que la llamada no se hizo por separado. En lugar de todas las retenidas sale un solo resumen: **Ver mensaje de estado** indica cuándo. |
| **Enviado en un resumen** | Se retuvo, y un solo resumen informó a la persona de todas las retenidas. **Ver mensaje de estado** indica cuándo. |
| **Omitido** | Se retuvo, y ningún resumen tuvo que informar de ella: ya nadie la necesitaba, o en su lugar salió el propio aviso. |

## WhatsApp y Telegram

Un mensaje de WhatsApp está **En cola** mientras OneUptime lo entrega, **Enviado** en cuanto WhatsApp lo acepta, **Entregados** en cuanto llega al teléfono, y **Leído** en cuanto se abre, si la persona comparte las confirmaciones de lectura. **Fallido** es un mensaje que WhatsApp no pudo entregar, y **Advertencia** uno que envió con una advertencia: **Ver mensaje de estado** indica lo que informó WhatsApp. **Error** y **Saldo insuficiente** significan que no se envió, igual que en un SMS.

Telegram no informa de nada después de aceptar un mensaje, así que el estado **Enviado** de un mensaje de Telegram es verde: Telegram lo publicó en el chat, y ese es su último estado.

## Correo, push, webhooks y espacios de trabajo

Estas pestañas dicen **Éxito** o **Error**, y un correo puede decir más, como se ve abajo. **Éxito** significa que el servidor de correo aceptó el correo, que el servicio push aceptó la notificación, que la dirección del webhook respondió que recibió la solicitud o que el espacio de trabajo hizo lo que se pidió, y una notificación push cambia a **Error** si el servicio push informa más tarde de que no se entregó.

Donde el servidor lee los rebotes y las quejas de spam de su servicio de correo (consulta [Leer los rebotes y las quejas de spam](/docs/emails/email-providers#leer-los-rebotes-y-las-quejas-de-spam)), un correo enviado con los ajustes del propio servidor pasa de **Éxito** a **Entregados** en cuanto el servidor de correo del destinatario lo acepta, a **Rebotado** si ese servidor lo rechazó de forma definitiva, o a **Marcado como spam** si el destinatario lo marcó así. Un correo que el servicio de correo no envió, o que dejó de intentar entregar, pasa a **Error**. En los demás casos, y para un correo enviado a través del servidor de correo propio de tu proyecto, **Éxito** es su último estado.

**Ver mensaje de estado** indica por qué un mensaje está en **Error** o **Rebotado**, como hace **Motivo** en la pestaña **Espacio de trabajo**.

## Cuando un SMS se queda en Enviado

**Enviado** significa que el operador tiene el SMS y aún no ha respondido. La mayoría de los operadores responden en segundos o minutos, pero algunos nunca lo hacen: entonces Twilio también mantiene el SMS en `sent`, como muestran sus registros de mensajes, y OneUptime no puede saber si llegó.

Un SMS que se queda en **Enviando** es otra cosa: los informes de Twilio no llegan a OneUptime. Comprueba que Twilio puede llegar a tu servidor, y busca en el registro del servidor las líneas que empiezan por `Twilio callback refused`: consulta [Integración de Twilio](/docs/self-hosted/twilio-integration).

## Próximos pasos

:::cards
- [Integración de Twilio](/docs/self-hosted/twilio-integration): Conecta Twilio, y deja que sus informes de entrega lleguen a OneUptime.
- [Pasarela de SMS y llamadas](/docs/self-hosted/sms-and-call-gateway): Envía SMS y llamadas por una pasarela propia.
- [Métricas de entrega de notificaciones](/docs/self-hosted/notification-delivery-metrics): Cuenta lo que se entregó en toda la instalación.
:::
