# Spec 7 · Latido y comentarios de la MR

Estado: **escrita 22-12-2026 · por aprobar** · depende de la spec 4 (y usa la 2 y la 5) · plan completo en `agentes-plan.html` (secciones 6 y 8, «Aprobada con comentarios: hay que resolverlos antes»)

Todo es genérico: cualquier proyecto, en GitLab o GitHub. Technomar con TMS solo sirve de ejemplo.

## Problema

- **Cuando una tarjeta abre su MR, nadie la vigila por el agente.**
  - Hangar ya sondea las MRs cada 5 minutos (la bandeja de PRs) y guarda los comentarios nuevos, pero **nunca se los pasa a un agente**: hay que pulsar «enviar a la sesión».
  - Una MR aprobada con comentarios se queda así hasta que alguien se da cuenta.
- **Hangar no sabe de hilos.** Guarda comentarios sueltos, sin el hilo al que pertenecen ni si está resuelto. No puede saber qué está atendido y qué no, que es lo que pide la condición «todos los comentarios contestados» de la spec 2.
- **El agente no puede contestar ni resolver.** No tiene `glab` ni `gh` (spec 1) y el MCP de Hangar no tiene herramientas para eso. Aunque corrija, el revisor no ve en el hilo qué se hizo.
- **El estado de la tarea no puede volver atrás.** Los movimientos permitidos son por hacer→en marcha, en marcha|verificar→pausa, pausa→en marcha y en marcha→verificar. Mientras el agente atiende comentarios, la tarea tiene que quedarse en *verificar*.

## Objetivos

1. **Un latido por agente que no gasta cuota.** En la ficha del agente: *apagado*, cada 5, 10 (por defecto) o 30 minutos.
   - En cada vuelta lee, sin modelo, las MRs abiertas de sus tarjetas en revisión: hilos, notas nuevas, estado (abierta, fusionada, cerrada) y el comprobador de la spec 2.
   - Con el latido apagado, se revisa a mano: el botón «Revisar ahora» en la tarjeta, o la herramienta `check_merge_requests` de la mesa.
2. **Seguimiento de cada hilo.** Cada hilo (comentario en el código, comentario general, cuerpo de una revisión) tiene un estado:
   - **pendiente**: alguien escribió y el agente no ha contestado después;
   - **contestado**: el agente respondió después de la última nota de otra persona;
   - **resuelto**: resuelto en la forja, por quien sea.
   Si alguien vuelve a escribir en un hilo contestado o resuelto, pasa otra vez a **pendiente**. Esto también cuenta los comentarios que llegan con la aprobación o después.
3. **Despertar a la sesión de la tarjeta**, solo si hay hilos pendientes nuevos, y después de **2 minutos sin comentarios nuevos**: un revisor suele dejar varios seguidos, y así van todos juntos (ver pregunta 2).
   - Con el terminal abierto, Hangar le escribe ahí.
   - Si está cerrado, la reanuda con `--resume` y el mensaje. Eso ocupa un hueco de paralelo: si no hay, espera en la cola como cualquier otra.
   - El mensaje lista los hilos (quién, archivo:línea, texto) y dice qué hacer: corregir, pasar los tests, subir con `git_push` y contestar cada hilo con `mr_reply`, indicando el commit.
   - **La tarea se queda en verificar** mientras atiende los comentarios, porque volver a en marcha no está permitido. En Hangar la tarjeta pasa a «corrigiendo» y vuelve a «en revisión» cuando no quedan hilos pendientes.
4. **Contestar y resolver, solo en su propia MR.** Herramientas de la tarjeta:
   - `mr_threads`, de solo lectura: los hilos de su MR, con su estado.
   - `mr_reply(thread, body, commit?)`: contesta en ese hilo. Si se le pasa `commit`, Hangar comprueba que está en la rama subida y añade el enlace. Si la política del proyecto dice «el agente resuelve al contestar» (spec 2) y el hilo se puede resolver, lo resuelve.
   - Límites:
     - solo la MR que abrió esta tarjeta;
     - hasta 4000 caracteres;
     - no edita ni borra notas de nadie;
     - no aprueba, no fusiona, no cierra, no cambia etiquetas ni asignados.
   - Las respuestas salen con la cuenta de la forja con la que Hangar ya está conectado, que es la tuya. Por eso llevan una marca visible (ver pregunta 1).
5. **Pregunta o algo que no le toca decidir.** Si un comentario es una pregunta para ti o una decisión de producto, el agente te pregunta como en la spec 5 (aviso con respuesta) y la tarea pasa a *pausa*. El hilo sigue pendiente hasta que conteste.
6. **Lo que el latido avisa** (en los avisos, sin despertar a nadie):
   - «!12 cumple la política: fusiona una persona», la primera vez que el comprobador de la spec 2 sale en verde;
   - «!12 se fusionó»: la tarjeta pasa a *hecha* en Hangar. En el gestor no se mueve nada (no es uno de los movimientos permitidos), y lo que pasa con las tarjetas apiladas encima es de la spec 8;
   - «!12 se cerró sin fusionar»: la tarjeta se queda como está y te pregunta;
   - si la forja quita la aprobación tras un push, el comprobador lo enseña y no hace falta otro aviso.
7. **Que cuente para la spec 2.** La condición «todos los comentarios contestados» pasa a usar este seguimiento: ningún hilo pendiente, y en la forja resueltos los que se pueden resolver, cuando la política dice que los resuelve el agente.
8. **Sin avisos dobles.** Una MR que es de una tarjeta deja de generar el aviso genérico de «comentarios nuevos» de la bandeja de PRs: la atiende la tarjeta. La bandeja la sigue mostrando.

## No objetivos

- **Fusionar:** spec 9.
- **Redirigir la MR siguiente y actualizar en cascada las partes apiladas cuando se fusiona una:** spec 8.
- **Aprobar, cerrar, editar la descripción, cambiar etiquetas o asignados:** nunca.
- **Atender MRs que no abrió una tarjeta:** siguen en la bandeja de PRs, como hoy.
- **Mover la tarea a *hecha* en el gestor cuando se fusiona:** no es uno de los movimientos permitidos.

## Enfoque

### Datos (migración 57)
- `mr_threads`, con:
  - quién: `card_id`, la forja, el número de MR y el id del hilo;
  - el tipo (`diff`, `general` o `review`), el archivo y la línea;
  - `resolvable` y `resolved`;
  - la última nota (id, autor, fecha);
  - el estado (`pending`, `answered` o `resolved`) y `notified_at`.
- `mr_posted_notes` (`card_id` y `note_id`): las notas que publicó Hangar en nombre del agente. Así distingue sus respuestas de los comentarios de otros, aunque salgan con la misma cuenta.
- `agents` gana la columna `heartbeat_minutes` (0 = apagado).

### Forja (`forges/threads.rs`)
**Lectura de hilos**, con funciones puras que se prueban sin red:
- GitLab: `merge_requests/:iid/discussions`, con id, `individual_note`, `resolvable`, `resolved`, `position` y las notas;
- GitHub: por GraphQL, `reviewThreads` (id, `isResolved`, comentarios con archivo y línea), los comentarios generales y el cuerpo de las revisiones.

**Escritura**, solo en `mr_reply`:
- GitLab: `POST …/discussions/:id/notes` y, si toca, `PUT …/discussions/:id?resolved=true`;
- GitHub: `addPullRequestReviewThreadReply` y `resolveReviewThread`. Para un comentario general, una respuesta nueva que lo cita (`gh pr comment`).

### Código
- **`agents/heartbeat.rs`:**
  - un hilo con `recv_timeout`, como el vigilante de dependencias de la spec 6;
  - en cada vuelta recorre los agentes con latido y, de cada uno, las tarjetas en revisión con MR;
  - lee los hilos, actualiza `mr_threads` con una función pura, `reconcile(threads, posted, stored) -> cambios`;
  - aplica la espera de 2 minutos sin comentarios, despierta la sesión y lanza los avisos del objetivo 6;
  - no llama a ningún modelo.
- **El despertar** reutiliza lo de la mesa (spec 5): `send_line_to_terminal` si el terminal está abierto, y si no, «reanudar con mensaje» (`queue_first` con el mensaje pendiente).
- **El comprobador de la spec 2:** la condición `comments` usa `mr_threads` cuando la MR es de una tarjeta, y los hilos de la forja en el resto.
- **La bandeja de PRs:** `poll_open_prs` omite la notificación de una MR cuya rama es de una tarjeta.
- **Las reglas de la tarjeta** añaden: «si llegan comentarios de la MR: corrige, pasa los tests, sube y contesta cada hilo con `mr_reply` indicando el commit. Si es una pregunta para el usuario o una decisión que no te toca, pregúntale».

### Pantallas
- **Ficha del agente:** «Latido: apagado / 5 / 10 / 30 min».
- **Agentes › Tarjetas:** en las tarjetas en revisión o corrigiendo:
  - el chip «3 hilos pendientes» o «todo contestado»;
  - «Revisar ahora»;
  - la lista de hilos, con su estado y un enlace a la forja.
- **Grid:** el chip «corrigiendo · 3 hilos» en la tarjeta, como señal gruesa.
- **Mesa:** `cards` añade cuántos hilos tiene pendientes cada tarjeta, y `check_merge_requests` fuerza una vuelta del latido para el agente de la mesa.

### Por comprobar al empezar
- Contra la forja simulada: la lectura de hilos en GitLab y en GitHub, responder, resolver y la vuelta a pendiente con una nota nueva.
- **En la forja real, solo leer** hilos de una MR existente. **Ninguna respuesta ni resolución de prueba en un repo real** sin que me digas en cuál: propongo un repo de prueba tuyo (ver pregunta 5).

## Criterios de aceptación

1. **Un latido de 10 minutos sin comentarios nuevos** no despierta a nadie ni llama a ningún modelo (se ve en el registro de la vuelta).
2. **Tres comentarios en 1 minuto** generan un solo mensaje a la sesión, 2 minutos después del último, con los tres hilos.
3. **El terminal cerrado:** la tarjeta se reanuda con el mensaje y respeta el tope de paralelo (si está lleno, queda en cola). La tarea se queda en verificar y la tarjeta pasa a «corrigiendo».
4. **`mr_reply` con un commit:**
   - publica la respuesta con la marca y el enlace al commit;
   - resuelve el hilo si la política lo dice;
   - deja el hilo en *contestado*.
   Con un commit que no está en la rama subida, se rechaza. Sobre otra MR o sobre una nota ajena, se rechaza.
5. **Una nota nueva de otra persona en un hilo contestado** lo vuelve a *pendiente* y despierta otra vez a la sesión. Una nota publicada por Hangar no lo hace.
6. **La condición «comentarios contestados» de la spec 2** sale en rojo con un hilo pendiente y en verde cuando todos están contestados (y resueltos, si toca).
7. **Avisos:**
   - «cumple la política» llega una sola vez;
   - «se fusionó» deja la tarjeta en *hecha* sin tocar el gestor;
   - «se cerró» pregunta;
   - la bandeja no repite el aviso de una MR de tarjeta.
8. **No existe ninguna herramienta para aprobar, fusionar, cerrar o editar.** La prueba «nada fusiona» lo sigue vigilando.
9. **Tests de:**
   - `reconcile` en todos los casos (nueva, contestada, reabierta, resuelta en la forja, nota propia);
   - la lectura de hilos de GitLab y de GitHub;
   - la espera de 2 minutos;
   - el despertar con el terminal abierto y cerrado;
   - los límites de `mr_reply`.
   Pruebas de punta a punta contra una forja simulada. `cargo test` y `npm test` en verde.

## Preguntas abiertas

1. **Las respuestas salen con tu cuenta** (es la única que tiene Hangar). ¿Les pongo una marca?
   - Sí, al principio: «🤖 *Agente de Hangar (nombre del agente)*:» (lo que recomiendo: el revisor sabe que no lo escribiste tú).
   - Sin marca.
2. **Cuándo despertar:**
   - tras 2 minutos sin comentarios nuevos (lo que recomiendo: van todos juntos y gasta menos cuota);
   - nada más verlos.
3. **Latido por defecto** en un agente nuevo:
   - 10 minutos (lo que recomiendo), y solo hace algo si tiene tarjetas en revisión;
   - apagado, y lo enciendes tú.
4. **Autores que se ignoran** (bots de CI, análisis de código…):
   - una lista por proyecto, vacía por defecto (lo que recomiendo);
   - no ignorar a nadie.
5. **Dónde pruebo las respuestas reales** (escribir en una MR):
   - en un repo de prueba que me digas, en GitLab o GitHub (lo que recomiendo);
   - solo contra la forja simulada, y la prueba real la haces tú.
