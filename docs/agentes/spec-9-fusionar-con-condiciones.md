# Spec 9 · Fusionar con condiciones

Estado: **aprobada e implementada 22-12-2026** en la rama `feat/agents` (sin probar todavía en una forja real: esa prueba es tuya, en un repo sandbox) · depende de las specs 2, 7 y 8 · plan completo en `agentes-plan.html` (sección 8, «Fusionar, tags y ramas protegidas»)

**Por defecto no cambia nada.** Todo proyecto tiene hoy la política «nunca fusionar» (spec 2), y con esta spec la sigue teniendo. Solo se fusiona una MR cuyo destino tiene una regla «con condiciones» que **tú** guardaste en «Ajustes del proyecto › Integración», y solo cuando Hangar vuelve a leer la MR en la forja y se cumplen todas sus condiciones.
- Es genérica: vale para cualquier proyecto, GitLab o GitHub.
- Las reglas de Technomar (las MRs a `dev`/`main` publican una build) son solo un ejemplo de por qué una rama puede ser delicada.

## Decisiones (22-12-2026)

- **Lo pide el agente** con `merge_request_merge`. Hangar no fusiona solo desde el latido.
- **En las ramas que publican build, nunca:** Hangar solo avisa, aunque la regla diga «con condiciones».
- **Sin margen de espera:** si todo se cumple, se fusiona.
- **Deja un comentario en la MR** con la marca «🤖 Agente de Hangar (nombre)», la regla y las condiciones cumplidas.

## Problema

1. **El ciclo se para en «cumple la política».** La spec 7 avisa una vez de que una MR cumple todas las condiciones, pero alguien tiene que entrar en la forja y pulsar «Merge», también en ramas donde el equipo ya decidió que basta con las condiciones (por ejemplo, las partes de una feature hacia su `feat/<feature>/base`).
2. **La política ya dice cuándo se podría fusionar, pero nada la aplica.** `policy::check` existe y es puro, pero no hay ninguna acción que lo use antes de fusionar.
3. **Un agente no debe poder fusionar por su cuenta.** Hoy no tiene ninguna herramienta para hacerlo (la prueba «nada fusiona» lo garantiza). Si se añade algo, tiene que seguir siendo Hangar quien decide, con datos leídos en ese momento.

## Objetivos

1. **`merge_request_merge`**, una herramienta de la tarjeta que **pide** fusionar su propia MR. No fusiona por sí misma:
   1. Hangar vuelve a leer la MR en la forja en ese momento: estado, destino, aprobaciones, pipeline, hilos, conflictos, borrador, etiquetas y el commit de cabeza;
   2. busca la regla del destino en la política;
   3. aplica `policy::check`, que exige la más estricta entre la forja y la política;
   4. fusiona **solo** si la regla es «con condiciones» y todas se cumplen;
   5. si falta algo, contesta qué falta, y la tarea sigue en verificar.
2. **Fusionar justo lo que se comprobó.** La fusión lleva el commit de cabeza que se leyó: en GitLab, `sha`; en GitHub, `--match-head-commit`. Si alguien subió algo entre la comprobación y la fusión, la forja la rechaza y no se fusiona nada.
3. **El método y el borrado de la rama, de la política:** merge commit, squash o fast-forward (rebase en GitHub), y borrar la rama de origen o no.
4. **Después de fusionar:**
   - la tarjeta pasa a hecha;
   - llega el aviso «!N fusionada por Hangar (política de `<destino>`)»;
   - la cascada de la spec 8 pone al día las partes de encima;
   - el gestor de tareas **no se toca**: ninguna de las transiciones permitidas mueve una tarea a «hecha».
5. **Un interruptor general** en «Integración»: «Hangar puede fusionar en este proyecto». Está apagado por defecto. Apagado, ninguna regla fusiona aunque diga «con condiciones», y la herramienta contesta que está apagado.
6. **Que se vea quién fusionó:**
   - un registro por fusión (MR, destino, regla, condiciones tal como se leyeron y commit);
   - el texto en la MR, si la forja lo deja (el mensaje de merge commit o un comentario con la marca de Hangar);
   - el historial de la tarjeta.

## No objetivos

- **Aprobar MRs.** Nunca, ni aquí ni después.
- **Crear tags.** La política solo tiene «nunca» (un tag publica en producción).
- **Push a una rama protegida.** Nada cambia en `git_push`: a una rama protegida solo se llega por MR.
- **Fusionar MRs que no son de una tarjeta,** ni las de compañeros.
- **Saltarse las condiciones:** no hay modo «forzar», ni para ti desde Hangar.
- **Mover la tarea a «hecha» en el gestor.**
- **Abrir la MR de la base de una feature a su destino:** sigue siendo solo un aviso (spec 8).

## Enfoque

### Política (spec 2)
- `Policy.merging_enabled: bool`, `false` por defecto: el interruptor general.
- Las reglas por destino, el método, `delete_branch` y las condiciones obligatorias en las ramas que publican build ya existen y no cambian.
- `validate` avisa si el interruptor está encendido y ninguna regla dice «con condiciones», o si una regla «con condiciones» apunta a una rama que publica build (ver pregunta 2).

### Forja (`forges/merge.rs`)
- `merge(repo, number, head_sha, method, delete_branch)`:
  - **GitLab:** `PUT merge_requests/:iid/merge` con `sha`, `squash` y `should_remove_source_branch`. Fast-forward es el método del proyecto: si la forja no lo admite, se avisa en vez de fusionar.
  - **GitHub:** `gh pr merge <n> --merge|--squash|--rebase --match-head-commit <sha> [--delete-branch]`.
- `MergeFacts` gana `head_sha`.
- Ningún otro sitio de Hangar llama a `merge`. Una prueba lo comprueba buscando las llamadas.

### Hangar (`agents/merging.rs`)
- `attempt(conn, card, forge) -> Attempt{merged, verdict, reason}`. Encadena estos pasos:
  1. el interruptor;
  2. que la MR sea de la tarjeta;
  3. que esté abierta;
  4. la regla del destino;
  5. `check` con datos recién leídos (`pending_threads` de la spec 7 incluido);
  6. `merge` con el sha leído.

  Es pura contra un trait de forja, así que se prueba con la forja simulada.
- Registro en una tabla nueva, `card_merges` (migración 59).
- Después: `set_state(done)`, el aviso y `cascade::spawn(Merged)`.

### Herramientas
- **Tarjeta:** `merge_request_merge`, sin argumentos (siempre su propia MR). No lleva `readOnlyHint`. La prueba «nada fusiona» cambia: la única herramienta que puede fusionar es esta, y solo a través de `merging::attempt`.
- **Mesa:** no la tiene, porque la mesa no trabaja MRs.
- **Reglas de la tarjeta:** pídela solo cuando `merge_check` dé todo en verde y no quede ningún hilo pendiente. Si la respuesta es «falta X», no insistas.

### Disparador (ver pregunta 1)
- Por defecto, lo pide el agente.
- Opción: Hangar intenta la fusión en el latido, en cuanto la MR cumple la política. Es el aviso de la spec 7, pero actuando.

### Pantallas
- **«Integración»:** el interruptor «Hangar puede fusionar en este proyecto», con el aviso de qué reglas fusionarían.
- **Tarjeta:** «¿Se podría fusionar?» (spec 2) dice además «Hangar la fusionaría» o «no: interruptor apagado o regla "nunca"».
- **Avisos:** «fusionada por Hangar» y «no se fusionó: falta X», este último solo cuando lo pidió el agente.

### Por comprobar al empezar
- Contra la forja simulada: que una cabeza que cambia entre la lectura y la fusión se rechaza, y que con «nunca» o el interruptor apagado no sale ninguna escritura.
- **Ninguna fusión en una forja real.** La primera prueba real la haces tú, en un repo sandbox, como en las specs 7 y 8.

## Criterios de aceptación

1. **Un proyecto con la política por defecto:** `merge_request_merge` contesta que en este proyecto Hangar no fusiona, y no se hace ninguna llamada a la forja que escriba.
2. **Interruptor encendido y regla `feat/*/base → con condiciones`** (aprobadores 1, pipeline, comentarios): una MR aprobada, en verde y sin hilos pendientes se fusiona con el método de la política y el sha leído. La tarjeta pasa a hecha, llega el aviso, se lanza la cascada y el gestor no se toca.
3. **Falta una aprobación, o queda un hilo pendiente:** no se fusiona, la respuesta dice qué falta y la tarea sigue en verificar.
4. **La cabeza cambia entre la comprobación y la fusión:** la forja la rechaza, no se fusiona y la respuesta lo dice.
5. **Destino con regla «nunca», o sin regla:** no se fusiona, aunque las condiciones de la forja se cumplan.
6. **Una rama que publica build:**
   - sin aprobadores y pipeline obligatorios, la regla no se guarda (spec 2, ya hecho);
   - con ellos, se comporta como diga la pregunta 2.
7. **La prueba «nada fusiona»:** fuera de `merging::attempt` no hay ninguna llamada a `forges::merge::merge`, y ninguna herramienta aprueba ni crea tags.
8. **Tests de `attempt`** contra la forja simulada: interruptor, regla, cada condición, cabeza cambiada, MR ajena, MR cerrada o ya fusionada. También el registro en `card_merges`. `cargo test` y `npm test` en verde.

## Preguntas abiertas

1. **¿Quién pide fusionar?**
   - El agente, con `merge_request_merge`, cuando `merge_check` da todo en verde (lo que recomiendo: es lo que dice el plan, y queda en su sesión por qué lo pidió).
   - Hangar solo, en el latido, en cuanto se cumple la política: sin modelo y sin esperar a que el agente despierte.
   - Las dos.
2. **Ramas que publican build** (las fijas de Hangar, la rama por defecto; en TMS, `dev` y `main`):
   - Hangar no fusiona nunca en ellas, aunque la regla diga «con condiciones», y solo avisa (lo que recomiendo para empezar: fusionar ahí publica una build y en muchos equipos es una decisión de personas).
   - Fusiona si la regla lo dice, con aprobadores y pipeline obligatorios (lo que ya garantiza la spec 2).
3. **Un margen antes de fusionar**, por si alguien está a punto de comentar:
   - ninguno: si todo se cumple, se fusiona (lo que recomiendo, porque las aprobaciones ya son ese margen);
   - esperar N minutos desde la última aprobación o comentario.
4. **Dejar constancia en la MR:**
   - un comentario corto con la marca «🤖 Agente de Hangar (nombre)», la regla y las condiciones cumplidas (lo que recomiendo);
   - solo el registro en Hangar.
