# Spec 8 · Ramas apiladas y cascada

Estado: **escrita 22-12-2026 · por aprobar** · depende de las specs 6 y 7 · plan completo en `agentes-plan.html` (sección «Las dependencias mandan»)

**Es genérico y opcional.** Solo actúa sobre tarjetas que arrancaron **apiladas** (spec 6), y eso solo pasa si un proyecto, en sus reglas de dependencias, elige «puede arrancar apilada» para algún estado. Un proyecto que nunca apila no ve nada de esta spec: ni ajustes nuevos ni cambios en su flujo.
- Las ramas base salen de cada tarjeta (su `base_branch`, la tarjeta de abajo, la feature), nunca de un nombre fijo.
- Funciona en GitLab y en GitHub.
- Technomar con TMS (`feat/<feature>/base`) es solo un ejemplo.

## Problema

Con la spec 6, una tarjeta puede arrancar desde la punta de la de abajo, y su MR apunta a la rama de la de abajo. Pero después nadie la mantiene:

1. **Cuando la de abajo se fusiona, la MR de arriba sigue apuntando a una rama ya fusionada** (y a menudo borrada).
   - GitHub la redirige solo a la base cuando se borra la rama fusionada.
   - GitLab también lo hace al fusionar, pero con límites: hasta 4 MRs y detrás de un feature flag.
   - Hangar no lo comprueba en ningún caso.
2. **Las partes de arriba se quedan atrás.**
   - Si la de abajo cambia por los comentarios de review (spec 7), las de arriba no tienen ese cambio.
   - Si la de abajo se fusionó con *squash*, la de arriba arrastra los commits viejos y su MR enseña cambios que ya están en la base.
3. **La tarjeta de arriba no se entera:** sigue «apilada sobre» una tarjeta hecha, y su MR mezcla trabajo ajeno.
4. **Un conflicto al actualizar no tiene camino.** Nadie lo detecta, nadie lo resuelve y nadie te pregunta.
5. **Reescribir una rama no está permitido.** La spec 1 dejó `git_push` sin force a propósito, y apuntó que reescribir con `--force-with-lease`, solo en ramas propias, llegaría aquí.

## Objetivos

1. **Detectar los dos momentos que piden una cascada**, sin gastar cuota:
   - **la parte de abajo se fusiona:** lo ve el latido de la spec 7;
   - **la parte de abajo cambia**, porque se sube un commit nuevo con `git_push`: Hangar lo sabe al instante.
2. **Redirigir la MR de arriba.** Cuando la de abajo se fusiona, la MR de arriba debe apuntar al destino que tenía la de abajo.
   - Hangar comprueba si la forja ya lo hizo.
   - Si no, la redirige él. Es una escritura en la forja, pero solo sobre la MR de la propia tarjeta y solo en el destino.
   - En Hangar, la tarjeta deja de estar «apilada» y su base pasa a ser ese destino.
3. **Actualizar la rama de arriba, y en cascada las siguientes**, con la estrategia del proyecto (ver pregunta 1):
   - **merge:** `git merge origin/<nueva base>`. No reescribe nada y no hace falta force.
   - **rebase:** `git rebase --onto origin/<nueva base> <punta vieja de la de abajo>`. Quita limpio los commits que ya entraron, también tras un *squash*. Se sube con `--force-with-lease`, y **solo** en una rama que subió un agente y que es de esta tarjeta. Con una pila de varias se usa `--update-refs` (git 2.38+).
   - **La hace Hangar, sin modelo**, en el worktree de la tarjeta y solo si está limpio y la sesión no está a media tarea. Si está trabajando, Hangar no le toca el worktree: le avisa («la parte de abajo cambió: integra `origin/<rama>` cuando llegues a un punto bueno») y lo hace el agente.
   - Si sale limpio, Hangar sube, y la MR (con su pipeline) lo comprueba (ver pregunta 2).
   - Sigue por la siguiente parte de la pila, de abajo arriba.
4. **Conflicto → primero el agente, luego tú.**
   - Hangar aborta (`merge --abort` o `rebase --abort`), así que el worktree queda como estaba.
   - Despierta a la tarjeta con los archivos en conflicto: «integra `origin/<base>`, resuelve, pasa los tests y sube».
   - Si el agente no puede decidir, te pregunta (spec 5) y la tarea pasa a *pausa*.
   - Las partes de más arriba esperan a que esa se resuelva.
5. **Que se vea.**
   - La tarjeta dice «actualizando sobre `<base>`», «conflicto al actualizar» o «al día con `<base>`».
   - La mesa, con `cards`, dice lo mismo.
   - Hay un aviso cuando una cascada termina («CU-103 y CU-104 actualizados sobre dev») y cuando se atasca.
6. **Cuando todas las partes de una feature están en su base**, un aviso: «todas las partes de `<feature>` están en `<base>`». Hangar no abre la MR de la base a su destino (ver pregunta 4).
7. **Al tope de apilado de la spec 6** (4 sin fusionar) no le cambia nada. La cascada hace que la pila baje sola a medida que se fusiona.

## No objetivos

- **Fusionar:** spec 9.
- **Apilar en proyectos que no lo eligieron**, o cambiar cuándo se apila: eso lo deciden las reglas de la spec 6.
- **Avisar de que dos tarjetas independientes tocan los mismos archivos:** queda para otra spec.
- **Reescribir ramas que no son de la tarjeta**, ramas protegidas o la base de una feature: nunca.
- **Hacer push a la base**, ni siquiera para «ponerla al día».

## Enfoque

### Datos (migración 58)
- `agent_cards.stack_base_sha`: el commit de la parte de abajo sobre el que está la rama ahora. Se apunta al arrancar apilada y después de cada actualización. Es la «punta vieja» que necesita `rebase --onto`.
- `agent_cards.sync`: `null`, `updating`, `conflict` o `current`, más un texto con el motivo.
- La estrategia vive en la política de integración del proyecto (spec 2): `stackUpdate: "merge" | "rebase"`. Solo se enseña si el proyecto apila.

### Código
- **`agents/cascade.rs`:**
  - `plan(conn, card_below, event)`: qué tarjetas hay encima, en orden, y qué hacer con cada una (redirigir, actualizar, avisar al agente o esperar). Es una función pura.
  - `update(worktree, strategy, new_base, old_tip)`: el merge o el rebase, con `fetch` antes, `abort` si hay conflicto y la lista de archivos en conflicto. Se prueba con repos git reales y temporales (merge, rebase, *squash* y conflicto).
  - `run(app, card_below, event)`: aplica el plan, sube (force solo con `rebase` y solo en ramas propias), redirige la MR, actualiza `stacked_on`, `base_branch` y `stack_base_sha`, avisa y despierta a la spec 6 (`deps::wake`) para que arranque lo que esperaba al merge.
- **`git_tools::push_rewrite`:** `--force-with-lease=<rama>:<sha esperado>`. La llama solo Hangar en una cascada, nunca el agente. Se rechaza si la rama es protegida (spec 2), si no es de un agente o si no es la rama de esa tarjeta. La regla fija de la spec 1 sigue: el agente no puede forzar.
- **Forja (`forges/merge.rs`):** `retarget(repo, number, branch)`.
  - GitLab: `PUT merge_requests/:iid` con `target_branch`.
  - GitHub: `gh pr edit <n> --base <rama>`.
  - Antes, Hangar vuelve a leer el destino, por si la forja ya lo cambió.
- **Disparadores:**
  - el latido de la spec 7, al ver «se fusionó», llama a `cascade::run(..., Merged)`;
  - `git_push` de una tarjeta que tiene otras encima llama a `cascade::run(..., Moved)`.
- **Despertar en un conflicto:** reutiliza `heartbeat::wake`, con un mensaje de una línea.

### Pantallas
- **«Ajustes del proyecto › Integración»:** «Actualizar partes apiladas: merge (no reescribe) / rebase (historia limpia, sube con force-with-lease)». Solo aparece si las reglas de dependencias del proyecto tienen algún «apilar».
- **Agentes › Tarjetas y grid:** el chip de sincronización («al día con dev», «actualizando», «conflicto al actualizar»).
- **Avisos:** cascada hecha, conflicto, y feature completa en su base.

### Por comprobar al empezar
- Con un repo local de prueba: merge y rebase sobre una base que recibió la de abajo con *merge commit*, con *squash* y con *fast-forward*. Que `rebase --onto` con la punta vieja deja solo los commits propios.
- Contra la forja simulada: redirigir solo si hace falta.
- **Ninguna escritura en una forja real** (redirigir, force push) sin que lo pruebes tú, como en la spec 7.

## Criterios de aceptación

1. **Un proyecto sin ninguna regla «apilar»:** no hay ningún ajuste nuevo y `git_push` se comporta igual que hoy.
2. **Pila A ← B ← C, y A se fusiona con merge commit** (estrategia merge):
   - la MR de B pasa a apuntar al destino de A (o Hangar ve que la forja ya lo hizo);
   - B se actualiza con `merge origin/<base>` y se sube sin force;
   - después C se actualiza sobre B;
   - las tarjetas dicen «al día» y llega un aviso.
3. **A se fusiona con *squash***, con la estrategia rebase: B queda con solo sus commits sobre la base (`rebase --onto` con la punta vieja) y se sube con `--force-with-lease`. La MR de B ya no enseña los cambios de A.
4. **A cambia por comentarios de review** (un push nuevo):
   - si B está limpia y su sesión no está trabajando, Hangar la actualiza sola;
   - si B está trabajando, recibe un aviso en su sesión y Hangar no toca su worktree.
5. **Conflicto al actualizar B:**
   - el worktree queda como estaba;
   - B se despierta con los archivos en conflicto;
   - C espera;
   - el chip dice «conflicto al actualizar»;
   - si el agente pregunta, la tarea pasa a pausa.
6. **`push_rewrite` se rechaza** en una rama protegida, en una rama que no subió un agente y en la rama de otra tarjeta. El agente sigue sin ninguna herramienta que fuerce, y la prueba «nada fusiona» sigue en verde.
7. **Cuando la última parte de una feature entra en su base**, llega el aviso «todas las partes … están en …» y no se abre ninguna MR.
8. **Tests de:**
   - `plan` (pila de 1 a 4, rombo, parte hecha, parte en pausa);
   - `update` con repos git reales (merge, rebase, *squash*, *fast-forward*, conflicto y abort);
   - los rechazos de `push_rewrite`;
   - redirigir solo si hace falta, contra la forja simulada.
   Además, una cascada de punta a punta en Hangar dev con un repo local y la forja simulada. `cargo test` y `npm test` en verde.

## Preguntas abiertas

1. **Estrategia por defecto** en un proyecto que apila:
   - **merge** (lo que recomiendo): no reescribe nada y no hace falta force, y los comentarios de review siguen en su sitio. Con *squash* puede dar más conflictos, que resuelve el agente.
   - **rebase:** la historia queda limpia y maneja bien el *squash*, pero sube con `--force-with-lease` y las MRs se reescriben.
   - Sin valor por defecto: el proyecto la elige la primera vez que apila.
2. **Tests locales tras una actualización limpia:**
   - no; sube y deja que lo compruebe el pipeline de la MR (lo que recomiendo: no gasta cuota, y el pipeline pasa igual);
   - sí; despierta al agente para que pase los tests antes de subir (gasta cuota en cada cascada).
3. **Si la parte de abajo cambia mientras la de arriba está trabajando:**
   - avisar a la sesión de arriba y que integre cuando pueda (lo que recomiendo: Hangar no toca un worktree en uso);
   - esperar a que termine el turno y actualizar entonces Hangar.
4. **Cuando todas las partes de una feature están en su base:**
   - solo un aviso (lo que recomiendo: llevar la base a su destino es una decisión de personas, y en algunos proyectos publica una build);
   - que Hangar abra la MR de la base a su destino. Nunca la fusionaría: eso sigue siendo cosa de la spec 9 y su política.
