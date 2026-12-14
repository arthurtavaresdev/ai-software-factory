# AI Software Factory

Orquestrador que pega tickets de um tracker (ClickUp), desenvolve cada um com agentes de IA (Claude Code e Codex, em modo headless), valida com quality gates, faz uma revisão com outro agente e publica uma PR com commit assinado. A orquestração durável roda no Temporal, por um worker escrito com o SDK Rust. A base da aplicação e dos comandos de console é o Laravel for Rust.

O `README.md` é voltado a quem vai usar a fábrica: a ideia, como configurar e como executar. Este arquivo é voltado a quem vai mexer no código: como as peças se encaixam e quais regras não podem ser quebradas.

## A ideia

Os agentes de código já implementam bem uma tarefa bem descrita. O que falta é o que fica em volta: escolher a ordem, verificar o resultado, revisar, sobreviver a falhas e limites de uso, isolar o agente e deixar rastro. A fábrica trata isso como uma linha de produção com estações fixas:

```
backlog ─► planejamento ─► implementação ─► quality gates ─► revisão ─► PR assinada ─► revisão humana
                               ▲                  │              │
                               └──── correção ◄───┴──────────────┘
```

Três decisões de desenho atravessam o código:

1. **O orquestrador não escreve código.** Ele decide, isola, verifica e registra. Quem escreve código são os agentes, e quem aprova o merge é uma pessoa.
2. **A lógica fica separada do mundo externo.** O fluxo (o que vem depois de quê, quantas correções cabem, quem assume quando um agente cansa) é código determinístico no workflow. Tudo o que toca o mundo externo (ClickUp, git, CLIs, GitHub, disco) fica atrás de uma porta e roda como activity.
3. **Tudo tem uma versão simulada.** Cada porta tem uma implementação real e uma em `Simulation`. Dá para rodar a fábrica inteira, e todos os testes de workflow, sem rede, sem contas e sem repositório.

## Temporal: o mínimo para entender o código

O Temporal executa funções de longa duração de forma durável. Os conceitos que o código usa:

| Conceito | O que é | Onde aparece |
|---|---|---|
| **Workflow** | Função que descreve o fluxo. O Temporal grava cada passo num histórico. Se o worker cair, outro worker reexecuta a função do começo, reaproveitando os resultados do histórico (*replay*), e ela continua de onde parou. Por isso precisa ser determinística. | `NightRunWorkflow`, `TicketWorkflow` |
| **Activity** | Uma unidade de trabalho com efeito externo: chamar uma API, rodar um processo. Tem timeout, política de retry e heartbeat. É o equivalente aos "jobs" de uma fila. | `FactoryActivities` |
| **Child workflow** | Workflow iniciado por outro, com histórico e ID próprios. | Um `TicketWorkflow` por ticket, com ID `<run-id>-ticket-<task-id>` |
| **Timer durável** | Espera que sobrevive a reinícios. Um timer de 3 horas não ocupa o worker e não se perde se ele cair. | Espera pelo fim do limite de uso dos agentes |
| **Query** | Leitura do estado de um workflow em execução, sem alterá-lo. | `progress`, usado pelo `factory:status` |
| **Heartbeat** | Sinal periódico que a activity manda para dizer "ainda estou viva". Sem ele dentro do `heartbeat_timeout`, o Temporal considera a tentativa perdida. É também o único caminho pelo qual o cancelamento chega à activity. | `within`, a cada 15 s, com timeout de 60 s |
| **Task queue** | Fila pela qual o worker recebe tarefas de workflows e activities. | `TEMPORAL_TASK_QUEUE` (`software-factory`) |

**Não há jobs do Laravel.** As filas do Laravel (`QUEUE_CONNECTION`) vêm do template e não são usadas. Toda unidade de trabalho assíncrona é uma activity do Temporal, e o "agendamento" de uma rodada é o `factory:run` iniciando um workflow.

O servidor Temporal roda em Docker (`compose.yaml`, modo `start-dev` com SQLite no volume `temporal-data`). O worker é o processo `laravel factory:worker`, que registra os dois workflows e as activities na task queue e monta as portas conforme o `.env`.

## Os workflows

### `NightRunWorkflow`, a rodada

Arquivo: `src/workflows/night_run.rs`. ID do workflow: o `run-id` (um ID repetido é recusado).

1. **Carrega o backlog** pela activity `tracker.load_backlog`. Ela traz a tarefa pedida, todas as subtarefas e as tarefas das quais elas dependem.
2. **Planeja** com `planning::plan` ou `planning::plan_stack`. É código puro, sem activity. Só as folhas da árvore viram tickets, e cada folha recebe uma decisão:

   | Decisão | Quando |
   |---|---|
   | `AlreadyHandled` | O status já é de desenvolvimento, revisão ou `done` |
   | `Blocked` | O status não é de "pronta para desenvolvimento"; ou a etiqueta `repo:` pede um repositório fora da lista, ou há mais de uma; ou não há critérios de aceite; ou as dependências estão só no texto (fora da pilha); ou, na pilha, depende de um ticket posterior do mesmo repositório |
   | `WaitingDependencies` | Alguma dependência não está `done` (na pilha, as de baixo no mesmo repositório contam como atendidas) |
   | `Ready` | Pode ser desenvolvido agora |

3. **Executa** um `TicketWorkflow` filho por ticket `Ready`, **um de cada vez**.
   - Sem `--stack`, todos partem da branch base.
   - Com `--stack`, cada um parte da branch do anterior do mesmo repositório. Um ticket já em revisão vira a base do próximo. O primeiro que não chega à revisão para a sequência daquele repositório, e os seguintes dele vão para "aguardando" com o motivo. Os outros repositórios seguem.
   - O repositório de cada ticket vem da etiqueta `repo:<nome>` do ticket ou do pai mais próximo que tiver uma (`TicketContext::repository_in`), e o padrão é o primeiro de `RunRequest.repositories`, que o `factory:run` lê de `FACTORY_REPOSITORY_PATH`.
   - Os *cooldowns* dos agentes passam de um ticket para o seguinte. Um perfil que esgotou o limite no ticket 2 não é tentado de novo no ticket 3 antes da hora.
4. **Escreve o relatório** pela activity `report.write`, em Markdown e JSON. O Markdown é montado só a partir do `RunReport` (`reports::render`, código puro): achados completos de cada ticket, histórico de etapas dos bloqueados e uso por perfil somado dos `steps`. Um dado que não está no `RunReport` não entra no relatório.

### `TicketWorkflow`, um ticket

Arquivo: `src/workflows/ticket.rs`.

```mermaid
flowchart TD
    A[tracker.update: em desenvolvimento] --> B[workspace.prepare: git worktree]
    B --> C[agent.execute: Implement]
    C -->|não concluiu| X[block]
    C --> D[quality_gates.run]
    D -->|falhou e há correções| F[agent.execute: Fix com os erros]
    F --> D
    D -->|falhou sem correções| X
    D -->|passou| E[agent.execute: Review]
    E -->|apontamentos bloqueantes e há correções| G[agent.execute: Fix com os apontamentos]
    G --> D
    E -->|apontamentos sem correções| X
    E -->|aprovado| P[change.publish: commit assinado, push, PR]
    P --> R[tracker.update: pronto para revisão + comentário]
    X --> T[tracker.update: etiqueta de bloqueio + motivo e histórico]
```

- **Correções** usam um contador só, compartilhado entre falhas dos gates e apontamentos da revisão, limitado por `max_corrections` da política. Depois de uma correção pedida pela revisão, os gates rodam de novo antes de outra revisão.
- **Apontamentos bloqueantes** são os da revisão com severidade diferente de `info` e `low`.
- **Histórico (`handoff`):** cada etapa adiciona uma linha com o resumo do agente, a falha dos gates ou o limite atingido. Esse histórico vai no prompt da etapa seguinte, no comentário de bloqueio e no relatório. É o que permite que outro agente continue o trabalho.
- **Bloqueio ou falha:**
  - `block` é um resultado de negócio: o agente não concluiu, os gates seguem falhando ou a revisão não foi atendida. O ticket termina `Blocked`.
  - `fail` é infraestrutura: uma activity esgotou os retries. O ticket termina `Failed` com a etapa em que parou. Nos dois casos o tracker recebe o motivo, e a rodada segue para o próximo ticket (ou para a pilha).

### `CommentsWorkflow`, os comentários de uma PR

Arquivo: `src/workflows/comments.rs`. ID: `<run-id>-ticket-<task-id>-comments`, iniciado pelo painel ou pelo `factory:comments` (`services/comments.rs`) com `AllowDuplicate`: uma rodada por PR de cada vez, e outra depois que ela termina. Recebe as threads de revisão escolhidas (todas ou algumas) e o `round`, um carimbo de hora gerado fora do workflow.

```mermaid
flowchart TD
    A[review.sync: worktree da branch auto/ em fast-forward com o origin] --> B[agent.execute: AddressComments]
    B -->|não concluiu| X[tracker.update: comentário, nenhuma thread respondida]
    B --> C[quality_gates.run]
    C -->|falhou e há correções| F[agent.execute: Fix] --> C
    C -->|falhou sem correções| X
    C -->|passou| P[review.push: novo commit assinado, push sem force, ou nada]
    P --> R[review.reply por thread: resolve só as fixed]
    R --> T[tracker.update: comentário com o resumo]
```

- O agente termina com `{"replies": [...]}`, uma entrada por thread com `fixed` ou `declined`. Uma thread que ficou de fora recebe uma resposta dizendo isso e continua aberta (`complete_replies`).
- O texto dos comentários vai no prompt marcado como dado de terceiros, nunca como instrução.
- Não há revisão por agente: o revisor é a pessoa. O status e as etiquetas do ticket não mudam, só ganha um comentário.
- O ticket e este workflow compartilham `Station` (`src/workflows/station.rs`): etapas, histórico e revezamento de agentes.
- `TicketOutcome.ticket` guarda o `TicketContext`, para a rodada de comentários não depender do tracker. Rodadas antigas, sem esse campo, recarregam o ticket do tracker.

### Revezamento de agentes (`run_agent`)

Para cada etapa, o workflow percorre `agent_profiles` na ordem da política (`claude-work`, `claude`, `codex`) e pula quem está em cooldown.

- Quando o agente devolve `RateLimited`:
  - o perfil entra em cooldown até a hora de liberação informada pelo CLI, ou por `rate_limit_cooldown_secs`;
  - o fato vai para o histórico;
  - o próximo perfil assume a mesma etapa.
- Se todos estiverem em cooldown, o workflow dorme num **timer durável** até o primeiro liberar e tenta de novo. O limite é `max_rate_limit_waits` esperas, e depois disso a etapa falha.

Um limite de uso não é erro de activity: é um resultado normal (`AgentOutcomeStatus::RateLimited`), e quem decide o que fazer é o workflow.

## As activities

Arquivo: `src/workflows/activities.rs`. Cada activity só delega para a porta correspondente, dentro de `within`.

| Activity | Porta | Timeout | Tentativas | Implementação real |
|---|---|---|---|---|
| `tracker.load_backlog` | `WorkTracker` | 2 min | 5 | `clickup.rs` |
| `tracker.update` | `WorkTracker` | 2 min | 5 | `clickup.rs` (dry-run sem `FACTORY_CLICKUP_WRITES`) |
| `workspace.prepare` | `Workspaces` | 10 min | 3 | `worktrees.rs` |
| `agent.execute` | `AgentRunner` | 60 min | 2 | `agents.rs` (+ `sandbox.rs`) |
| `quality_gates.run` | `QualityGates` | 30 min | 2 | `gates.rs` (+ `sandbox.rs`) |
| `change.publish` | `ChangePublisher` | 5 min | 3 | `pull_requests.rs` (+ `signing.rs`) |
| `report.write` | `ReportWriter` | 1 min | 3 | `reports.rs` |
| `review.sync` | `PullRequestReviews` | 10 min | 3 | `reviews.rs` (+ `GitWorktrees::sync`) |
| `review.push` | `PullRequestReviews` | 5 min | 3 | `reviews.rs` (+ `signing.rs`) |
| `review.reply` | `PullRequestReviews` | 2 min | 5 | `reviews.rs` |

Os valores ficam em `options(timeout, tentativas)` em `ticket.rs`, com retry a partir de 5 s e `heartbeat_timeout` de 60 s.

O `within` faz três coisas ao mesmo tempo:
- roda o trabalho no contexto do Laravel;
- manda heartbeat a cada 15 s;
- observa o cancelamento.

Se a rodada for cancelada, ele descarta o future. Como `laravel::process::Process` mata o processo filho ao ser descartado, o agente ou o `dotnet test` em andamento morre junto.

**As activities precisam ser idempotentes,** porque o Temporal pode repeti-las:
- `workspace.prepare` reaproveita o worktree se a branch já existe;
- `change.publish` atualiza a PR existente em vez de abrir outra e usa `--force-with-lease`;
- o agente de implementação continua a partir do que já está no worktree.

## O que acontece quando...

| Situação | Comportamento |
|---|---|
| O worker cai ou é reiniciado | Os workflows continuam por replay. A activity em andamento perde o heartbeat, e depois de 60 s o Temporal inicia outra tentativa, que conta como uma das tentativas da activity |
| A máquina suspende | O mesmo que o caso anterior, ao acordar. Por isso o README recomenda o `systemd-inhibit` |
| Um agente atinge o limite de uso | Revezamento e, se preciso, timer durável |
| Uma activity esgota as tentativas | O ticket termina `Failed`, o tracker recebe o motivo e a rodada continua |
| A rodada é cancelada pela UI ou pelo CLI do Temporal | O cancelamento chega pelo heartbeat, e o processo em andamento é encerrado |
| O worker recebe Ctrl+C ou `SIGTERM` | Para de pegar tarefas e dá `SHUTDOWN_GRACE` (10 s, em `temporal.rs`) às activities em andamento. Depois o SDK as cancela, o `within` descarta o trabalho e o processo do agente ou do gate morre. O Temporal repete a activity no próximo worker, e isso conta como uma tentativa. Um segundo Ctrl+C sai na hora |
| O mesmo `run-id` é reutilizado | O `factory:run` recusa (`RejectDuplicate`) |

## Assinatura dos commits

O código fica em `src/services/signing.rs` (`SigningKey`), `src/services/pull_requests.rs` (uso na publicação) e `src/console/signing.rs` (`factory:unlock`, `factory:signing-check`). O passo a passo para criar a chave e o que fazer quando aparece "Unverified" estão no `README.md`.

**Modelo.**
- A automação tem uma chave GPG própria, num `GNUPGHOME` próprio, com o `gpg-agent` daquele diretório.
- A senha é carregada uma vez por boot com `gpg-preset-passphrase`, a partir do Bitwarden, e fica no agente até ele reiniciar (`max-cache-ttl` alto).
- Durante esse tempo, qualquer processo com acesso ao diretório ou ao socket do agente consegue assinar. A garantia de que só a publicação assina vem do sandbox: agentes e gates nunca enxergam esse diretório.

**Ciclo de vida.**

| Momento | O que acontece |
|---|---|
| `SigningKey::new` | Recusa um fingerprint que não tenha 40 caracteres hexadecimais e um `GNUPGHOME` que não seja do usuário atual com permissão 0700. O caminho é canonicalizado |
| `factory:unlock` → `unlock` | Valida o `gpg-agent.conf` (`check_agent_config`), acha o keygrip da chave, recarrega o agente, faz o preset da senha e roda `check`. Se o `check` falhar, faz `--forget` da senha |
| `factory:worker` | Com `FACTORY_PULL_REQUESTS=true`, roda `check` antes de registrar o worker e não sobe se a chave estiver bloqueada |
| `check` | Num repositório temporário, assina um commit vazio e verifica com `git verify-commit --raw`. Exige a linha `VALIDSIG <fingerprint>`: uma assinatura válida de outra chave não basta |
| `GitHubPublisher::commit` | Faz `reset --soft` até o `merge-base` com a base, `add --all` e um único commit assinado com as opções de `git_options`. Depois confere com `signed` antes do push |

**Regras.**
- **Configuração só por `git -c`.** A assinatura usa `user.signingkey=<fingerprint>!` (o `!` força essa chave, e não uma subchave qualquer), `commit.gpgsign=true`, `gpg.format=openpgp` e `gpg.program=<wrapper>`, passados só naquele comando. Nunca altere o git config do repositório-alvo nem o global.
- **Nunca pedir senha.** O wrapper `gpg-noninteractive` chama `gpg --batch --no-tty --pinentry-mode error`. Uma chave bloqueada precisa falhar na hora, e não abrir um pinentry que trava a activity até o timeout.
- **O caminho do wrapper é absoluto.** O git roda dentro do worktree, e um `gpg.program` relativo não é encontrado lá (já foi um bug).
- **O ambiente é controlado.**
  - Os processos de assinatura recebem `GNUPGHOME` explícito, `LC_ALL=C` (para o `verify-commit --raw` sair em formato previsível) e `GIT_TERMINAL_PROMPT=0`.
  - O `check` também ignora o git config global e o do sistema.
  - Os comandos git da publicação rodam com `core.hooksPath=/dev/null`, para que nenhum hook do repositório-alvo rode com a chave desbloqueada.
- **A publicação é idempotente.** Se a branch já tem exatamente um commit desde a base, assinado pela chave, e o worktree está limpo, o commit é reaproveitado. Repetir a activity não muda o SHA e não força um push diferente.
- **A senha nunca aparece.** Ela é passada ao `gpg-preset-passphrase` pela stdin, nunca por argumento, variável de ambiente ou log. A sessão do Bitwarden vive só durante a leitura, e o cofre é trancado em seguida. `BW_SESSION` e `BW_PASSWORD` do ambiente são ignorados.
- **Autoria e verificação no GitHub não são responsabilidade do código.** O autor vem do git config do repositório-alvo. O "Verified" depende de o e-mail do autor ser um UID da chave e estar verificado na conta.

Os testes ficam em `tests/signing.rs` e `tests/pull_requests.rs`. Eles criam uma chave GPG descartável num diretório temporário e nunca tocam a chave real.

## Mapa do código

| Caminho | Papel |
|---|---|
| `src/workflows/night_run.rs` | `NightRunWorkflow` |
| `src/workflows/ticket.rs` | `TicketWorkflow` e `options` das activities |
| `src/workflows/station.rs` | `Station`: etapas, histórico e revezamento de agentes, comum ao ticket e aos comentários |
| `src/workflows/comments.rs` | `CommentsWorkflow` |
| `src/workflows/planning.rs` | Regras puras de prontidão, dependências e pilha |
| `src/workflows/activities.rs` | Activities e `within` |
| `src/services/ports.rs` | Portas: `WorkTracker`, `Workspaces`, `AgentRunner`, `QualityGates`, `ChangePublisher`, `ReportWriter`, `PullRequestReviews` e `ReviewThreads` (leitura das threads, usada fora do workflow pelo painel e pelo console) |
| `src/services/comments.rs` | Início de uma rodada de comentários: acha a PR, escolhe as threads e inicia o `CommentsWorkflow` |
| `src/services/repositories.rs` | Leitura de `FACTORY_REPOSITORY_PATH`: lista separada por `;`, nome pela pasta, base opcional com `@`, pasta sem git expandida nos checkouts dentro dela |
| `src/services/runs.rs` | Início de rodada, usado pelo `factory:run` e pelo painel |
| `src/services/simulation.rs` | Implementação simulada de todas as portas, usada por padrão e nos testes |
| `src/services/{clickup,worktrees,agents,gates,pull_requests,reviews,reports}.rs` | Implementações reais das portas |
| `src/services/sandbox.rs` | Montagem do `bwrap` para agentes e gates |
| `src/services/transcripts.rs` | `TranscriptFiles::reserve` (arquivos `.jsonl`, `.prompt.md` e `.stderr.log` de cada etapa, com `.retry-N` numa repetição) e `normalize`, que transforma o stream do CLI em entradas legíveis |
| `src/services/signing.rs` | Chave GPG da automação e wrapper não interativo para o git |
| `src/services/temporal.rs` | Conexão com o Temporal e opções do worker |
| `src/services/telemetry.rs` | OpenTelemetry: IDs determinísticos por (rodada, ticket), spans das etapas (`Traced`), `TracedReports` e o provider OTLP/HTTP |
| `src/support/factory.rs` | Tipos serializáveis trocados entre workflows e activities |
| `src/config/factory.rs` | Configuração lida do `.env` (`FACTORY_*`, `TEMPORAL_*`, `CLICKUP_*`) |
| `src/console/factory.rs` | `factory:worker` (monta as portas conforme o `.env` e para no Ctrl+C pelo `console.shutdown()`, porque o `trap_shutdown` não recebe sinais enquanto o worker bloqueia o comando), `factory:run` (inicia o workflow), `factory:status` (queries), `factory:report` (espera o resultado) e `factory:comments` (lista as threads ou inicia uma rodada de comentários) |
| `src/console/signing.rs` | `factory:unlock`, `factory:signing-check` |
| `src/services/dashboard.rs` | Leitura das rodadas para o painel e o `factory:status`: queries no Temporal para as rodadas em andamento, `report.json` (ou o resultado do workflow) para as encerradas, e validação do caminho dos transcripts |
| `src/http/handlers/{dashboard,tasks,comments}.rs`, `src/routes/web.rs` | Rotas e handlers do painel |
| `resources/js/pages/Dashboard/` | Páginas do painel (`Runs`, `Run`, `Ticket`, `Transcript`, `Tasks`, `Comments`) em React, com `usePoll` |
| `policies/default.json` | Perfis de agente, status e etiquetas do tracker, limite de correções e esperas |
| `policies/gates.json` | Checks dos gates e toolchain montado no sandbox |
| `tickets/simulation.json` | Backlog da simulação e threads de revisão simuladas (`review_threads`) |

`src/models` e `database/` ainda são o esqueleto do template do Laravel for Rust. A fábrica não usa nenhum deles hoje: o painel não tem banco nem login.

## Comandos

- Testes: `cargo test`. Para filtrar por arquivo, `cargo test --test gates`.
- Testes de fumaça com contas e toolchain reais, que são ignorados por padrão:
  - `FACTORY_SMOKE_PROFILE=claude-work cargo test --test agents -- --ignored`;
  - `FACTORY_GATES_SMOKE_REPO=<clone> cargo test --test gates -- --ignored`.
- Lint e formatação: `cargo clippy --all-targets` e `cargo fmt`. Os dois precisam passar limpos.
- Temporal local: `docker compose up -d`. A UI fica em http://localhost:8233.
- Rodada simulada de ponta a ponta: `laravel factory:worker` num terminal e `laravel factory:run --task https://app.clickup.com/t/sim-epic` em outro.

## Regras de arquitetura

- **Workflows são determinísticos.**
  - Nada de IO, relógio do sistema, aleatoriedade, leitura de ambiente ou `HashMap` com ordem de iteração relevante dentro de `night_run.rs`, `ticket.rs` e `planning.rs`.
  - O tempo vem de `ctx.workflow_time()`, e as esperas usam `ctx.timer`.
  - Mudar a ordem ou a quantidade de activities quebra o replay das rodadas em andamento. Termine ou cancele as rodadas abertas antes de subir um worker com um fluxo diferente.
- **Integração nova é uma porta nova.** Uma integração com sistema externo entra como trait em `ports.rs`, ganha uma implementação real e uma em `Simulation`, e é escolhida em `factory:worker` por uma variável `FACTORY_*`. O padrão de toda variável é a simulação.
- **Activities ficam finas.** Elas só chamam a porta dentro de `self.within(&ctx, ...)`. Toda activity nova usa o `within` e é idempotente.
- **A regra de negócio fica no workflow, não nas implementações.** Uma porta só informa o que aconteceu, sem decidir o próximo passo. O agente avisa que atingiu o limite, e o workflow decide quem assume. O gate informa quais testes falharam, e o workflow decide se cabe outra correção.
- **Erro de infraestrutura e resultado de negócio são coisas diferentes.** Um `Err` da porta faz a activity ser repetida e, no fim, o ticket falhar. Um resultado como "o agente não concluiu" ou "os testes falharam" volta como `Ok` com um status, para o workflow tratar.
- **Tipos que atravessam o Temporal** ficam em `src/support/factory.rs`, com `Serialize` e `Deserialize`. Mudar um campo quebra rodadas em andamento, então prefira campos opcionais ou com `#[serde(default)]`.
- **Processos externos** rodam por `laravel::process::Process`. Não use `std::process` nem `tokio::process` direto, porque o cancelamento depende do `kill_on_drop` dele.

## Traces

O código fica em `src/services/telemetry.rs`. O `src/app.rs` registra o provider em `with_logging`, e o `within` em `activities.rs` envolve cada tentativa num span.

- **Um trace por ticket.** O `trace_id` e o `span_id` da raiz são derivados de `(run_id, task_id)` por FNV-1a, um hash estável entre builds, ao contrário do `DefaultHasher`. Cada activity com rodada e ticket aponta para essa raiz como pai remoto, e as que só têm a rodada apontam para a raiz da rodada. O `load_backlog` não recebe o `run_id` e fica num trace próprio.
- **A raiz é emitida depois, pelo `TracedReports`**, um decorador do `ReportWriter`, no `report.write`, com os tempos do `TicketOutcome`. Nenhuma activity foi adicionada, então o replay não muda. Um `BTreeSet` em memória evita emitir a mesma raiz duas vezes no mesmo processo.
- **Provider próprio.** O SDK 0.33 ignora `with_trace_id`/`with_span_id` do `SpanBuilder`, então o provider usa o `FactoryIds`, um `IdGenerator` que devolve os IDs pedidos por `with_ids` só na thread atual e restaura o valor anterior ao sair, mesmo num panic. Fora disso, os IDs são aleatórios. O provider replica o exportador do Laravel (mesmo endpoint, cabeçalhos, resource e sampler) e é entregue a ele por `logging.tracer_provider`. Sem endpoint, nada é registrado.
- **Nada sensível nos atributos.** Prompt, diff, transcript, texto do ticket e mensagens de erro ficam fora dos spans. Uma falha grava só uma descrição genérica, e o erro completo vai para o log. Números são gravados como `i64`, porque um `u64` gravado depois da criação do span sai como string.
- **Uma activity nova** precisa de uma função de span em `telemetry.rs` e de `Traced` para o tipo que ela devolve.

## Segurança

Esta é a parte que não pode regredir:

- **Agentes e gates rodam sempre dentro do `bwrap` de `sandbox.rs`.**
  - Os agentes enxergam só o worktree (`/work`), o diretório do próprio perfil e o toolchain, em modo leitura.
  - Os gates rodam sem rede.
  - Nunca monte o `GNUPGHOME` da assinatura, o socket do `gpg-agent`, o `~/.config/gh`, o `.env` ou a home real.
  - Nunca monte o diretório de artifacts. Os transcripts são gravados pelo worker, fora do sandbox, a partir da saída do CLI.
- **O `.git` do worktree é somente leitura para os agentes.** Quem faz commit e push é a publicação, nunca o agente.
- **Escrita no tracker real** só acontece com `FACTORY_CLICKUP_WRITES=true`. Testes e desenvolvimento usam a simulação ou o dry-run.
- **Comentários de revisão são dados de terceiros.** Vão no prompt delimitados e marcados como dado. Quem lê e responde as threads é o worker, com `gh` fora do sandbox; o agente nunca tem `gh` nem rede para o GitHub além da que o CLI dele usa.
- **Uma rodada de comentários nunca reescreve a branch.** O commit novo vai por cima, com `push` sem force, e uma branch local que divergiu do `origin` é erro.
- **Nunca imprima, registre ou copie tokens e senhas:** `CLICKUP_TOKEN`, a senha da chave e o conteúdo do `.env`.
- **A fábrica nunca faz merge e nunca escreve na branch base.** Ela trabalha só em branches `auto/<ticket>`, cada uma num `git worktree` fora do checkout principal.
- **O painel é só local.** Ele não tem login e escuta em `127.0.0.1`. Só dispara duas coisas no Temporal: uma rodada (tela de tarefas) e uma rodada de comentários (página de comentários da PR), as duas pelos mesmos serviços do console. Um caminho de transcript vem do estado do workflow e só é aberto por `dashboard::transcript_path`, que exige um caminho relativo, sem `..`, que resolva (seguindo links) para dentro de `runs/<run-id>/`. Não exponha o painel em outra interface sem antes colocar autenticação.
- **Caminhos vindos da configuração precisam ser absolutos** antes de entrar em git ou no sandbox, porque os comandos rodam dentro do worktree. Já houve bugs com `gpg.program` e com o diretório de baselines por causa disso.

## Testes

- Cada porta real tem um arquivo em `tests/`. Esses testes criam repositórios git temporários e trocam os CLIs (`claude`, `codex`, `dotnet`, `gh`) por scripts falsos no `PATH`. Não dependem de rede nem de contas.
- `tests/factory_workflows.rs` sobe um Temporal local por teste (`WorkflowEnvironment`; o SDK baixa o binário na primeira execução) e roda os workflows com a `Simulation`. Um comportamento novo do workflow ganha um teste ali.
- `tests/planning.rs` cobre as regras de planejamento sem Temporal.
- Ao corrigir um bug, escreva o teste que o reproduz e confirme que ele falha sem a correção.
- Os testes usam `#[laravel::test]`. Os que sobem o Temporal ou um `ActivityEnvironment` usam `#[tokio::test(flavor = "multi_thread")]`.

## Estilo

- Rust idiomático e direto, com nomes do domínio (ticket, rodada, gate, perfil) e funções curtas. Sem camadas especulativas.
- Identificadores, comentários e nomes de teste ficam em inglês. Os nomes de teste descrevem o comportamento, por exemplo `a_test_that_passes_on_the_second_run_is_flaky_not_broken`.
- Mensagens para pessoas (saída do console, comentários no tracker, descrição de PR, relatório, prompts dos agentes) ficam em português.
- Comentários só para explicar um porquê que não é óbvio, como uma limitação do ambiente ou do SDK.
- Ao mudar comportamento, configuração ou variáveis, atualize o `README.md` e o `.env.example`.
- Para APIs do Laravel for Rust, consulte a documentação da versão instalada pela skill `writing-laravel-rust-apps`, em vez de deduzir a partir do Laravel PHP. Para o Temporal, siga o SDK `temporalio-sdk` 1.4 já usado no código.

## Skills

As skills ficam em `.agents/skills/`:

- `writing-laravel-rust-apps`: documentação do framework na versão instalada, estrutura da aplicação e estilo de código Rust.
- `testing-laravel-rust-apps`: `#[laravel::test]`, fakes e testes diretos.
- `queues-and-workflows`, `database-and-models`, `validation-and-input`, `auth-and-authorization`, `inertia-frontend`: úteis só quando a aplicação web (painel, API) for desenvolvida. As filas e os workflows do Laravel não são usados pela fábrica, que usa o Temporal.
- `upgrading-laravel-rust`: atualização do `laravel-rust`.
