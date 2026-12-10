# AI Software Factory

> **Prova de conceito.** Este projeto é um experimento pessoal para responder uma pergunta: até onde dá para deixar agentes de IA desenvolvendo um backlog sozinhos durante a noite, com segurança, e encontrar de manhã pull requests prontas para revisão humana? Não é um produto e não está pronto para uso em produção.

## A ideia

As ferramentas de agentes de código (Claude Code, Codex) já conseguem implementar uma tarefa bem descrita. O gargalo deixa de ser escrever o código e passa a ser tudo o que fica em volta dele:

- escolher o que fazer e em que ordem, respeitando as dependências entre tarefas;
- garantir que o resultado compila, passa nos testes e segue as regras do repositório;
- revisar o que foi feito antes de chegar a uma pessoa;
- continuar quando um agente atinge o limite de uso, a máquina suspende ou algo falha no meio do caminho;
- isolar o agente para que ele não alcance credenciais, chaves de assinatura ou o resto da máquina;
- deixar um rastro claro do que aconteceu.

A proposta é tratar isso como uma **linha de produção**. O backlog vem do gerenciador de tarefas (ClickUp). Cada ticket passa por estações fixas: implementação, quality gates, correção, revisão por outro agente e publicação. O orquestrador não escreve código: ele decide, isola, verifica e registra. Os agentes são trocáveis, e a pessoa continua sendo quem aprova o merge.

```
backlog ─► planejamento ─► implementação ─► quality gates ─► revisão ─► PR assinada ─► revisão humana
                               ▲                  │              │
                               └──── correção ◄───┴──────────────┘
```

### Princípios

- **O humano decide o merge.** A fábrica entrega PRs, nunca faz merge, e nunca escreve na branch principal.
- **Durabilidade em vez de scripts.** Uma rodada dura horas. Por isso ela roda como workflow no [Temporal](https://temporal.io): sobrevive a quedas do worker, refaz etapas que falharam e espera de forma durável pelo fim do limite de uso de um agente.
- **Agentes em sandbox.** Cada agente roda num `bubblewrap` que enxerga só o worktree do ticket. Os quality gates rodam sem rede.
- **Desconfiar do agente.** Um agente que diz "terminei" sem alterar nada falha. Testes que já falhavam na base não contam contra o ticket, mas testes novos falhando contam. A revisão é feita por outra execução, que precisa devolver os apontamentos num formato estruturado.
- **Revezamento de agentes.** Os perfis (`claude-work`, `claude`, `codex`) seguem uma ordem de preferência. Quando um atinge o limite de uso, o próximo assume com o histórico do ticket.
- **Rastro auditável.** Commits assinados por uma chave GPG exclusiva, PR no template do repositório, comentário no ticket e um relatório da manhã em Markdown e JSON.

### O que a POC mostrou

Numa rodada real, contra um serviço .NET, a fábrica pegou um épico com sete subtarefas encadeadas e as desenvolveu em sequência, cada branch sobre a anterior, durante a madrugada. Seis chegaram a PR pronta para revisão, com commits verificados. A sétima foi bloqueada pela revisão, com os motivos registrados: dependia de uma decisão de negócio que não estava no ticket. Ao longo da noite, os três perfis de agente se revezaram por limite de uso sem intervenção.

Aprendizados e limitações:

- **A qualidade do ticket define o resultado.** Critérios de aceite claros geram PRs boas. Ambiguidade vira bloqueio, o que é o comportamento certo, mas custa tempo de agente. Uma etapa de triagem antes da implementação é o próximo passo natural.
- **O ambiente é metade do trabalho.** DNS dentro do sandbox, caminhos relativos, cache de pacotes sem rede, suspensão da máquina e cancelamento de processos deram mais trabalho que a integração com os agentes.
- **Os CI do repositório-alvo continuam sendo a palavra final.** Os gates locais cobrem build e testes, não todos os checks do pipeline.
- Hoje o projeto é feito para uma máquina Linux com `bwrap`, um tracker (ClickUp) e uma stack-alvo (.NET). Trocar qualquer uma dessas peças exige código.

### Stack

- Laravel for Rust (`laravel-rust` 0.3) como base da aplicação e dos comandos de console.
- [Temporal](https://temporal.io) com o SDK Rust (`temporalio-sdk`) para a orquestração durável.
- Claude Code (`claude -p`) e Codex (`codex exec`) como agentes, em modo headless.
- `bubblewrap` para o isolamento, `git worktree` por ticket, GPG para assinatura e `gh` para as PRs.

O restante deste documento descreve como a fábrica funciona e como executá-la.

## Fluxo

```mermaid
flowchart TD
    A[laravel factory:run --task LINK] --> B[NightRunWorkflow]
    B --> C[tracker.load_backlog: tarefa pai e subtarefas]
    C --> D{Planejamento}
    D -->|pronta| E[TicketWorkflow por ticket, em sequência]
    D -->|dependência pendente| W[Aguardando dependências]
    D -->|sem critério de aceite ou status inválido| X[Bloqueio]
    E --> F[ClickUp: Em desenvolvimento + etiqueta]
    F --> G[Agente implementa: claude-work, claude, codex]
    G --> H[Quality gates]
    H -->|falhou| I[Agente corrige, até max_corrections]
    I --> H
    H -->|ok| J[Agente revisa]
    J -->|apontamentos bloqueantes| I
    J -->|aprovado| K[Publica a mudança]
    K --> L[ClickUp: Pronto para revisão + link e testes]
    I -->|limite atingido| M[ClickUp: etiqueta de bloqueio + motivo]
    E --> R[Relatório da manhã]
    W --> R
    X --> R
```

Quando um perfil de agente atinge o limite de uso, o próximo da lista assume com o histórico do ticket (`handoff`). Se todos estiverem limitados, o workflow espera num timer durável do Temporal e retoma. Os perfis limitados passam de um ticket para o seguinte dentro da rodada.

## Requisitos

- Rust 1.99 ou superior e a CLI `laravel` (`~/.laravel/bin`).
- Docker com Compose.
- `protoc` e os `.proto` padrão do Google. No Fedora: `sudo dnf install protobuf-compiler protobuf-devel`.

## Executar

```sh
docker compose up -d                 # Temporal em 127.0.0.1:7233, UI em http://localhost:8233
systemd-inhibit --what=sleep:idle --why="Rodada da fábrica" laravel factory:worker   # worker do Temporal, mantenha aberto
laravel factory:run --task https://app.clickup.com/t/sim-epic
laravel factory:run --task <link> --stack   # sequência, cada branch sobre a anterior
laravel factory:status <run-id>      # etapa de cada ticket e agente em uso
laravel factory:report <run-id>      # espera o fim e imprime o relatório
```

Repita `--task` para incluir outras tarefas. Use `--run-id` para escolher o identificador. Um ID já usado é recusado. Se o worker parar no meio da rodada, basta iniciá-lo de novo: o Temporal retoma do ponto em que parou. O histórico fica no volume `temporal-data`.

O `systemd-inhibit` impede que a máquina suspenda enquanto o worker roda, mas a tela continua bloqueando normalmente. Sem ele, uma suspensão no meio da noite congela o agente que estiver rodando. Ao acordar, o Temporal dá aquela tentativa como perdida, porque o heartbeat parou, e começa outra, que continua do que já está no worktree: a rodada não se perde, mas as horas de suspensão sim. Fora do systemd, rode só `laravel factory:worker`.

O relatório e os eventos simulados do ClickUp ficam em `storage/app/factory/`.

## Configuração

| Variável | Padrão |
|---|---|
| `TEMPORAL_ADDRESS` | `http://localhost:7233` |
| `TEMPORAL_NAMESPACE` | `default` |
| `TEMPORAL_TASK_QUEUE` | `software-factory` |
| `TEMPORAL_UI_URL` | `http://localhost:8233` |
| `FACTORY_POLICY_PATH` | `policies/default.json` |
| `FACTORY_ARTIFACTS_PATH` | `storage/app/factory` |
| `FACTORY_SIMULATION_FIXTURE` | `tickets/simulation.json` |
| `FACTORY_SIMULATION_STEP_DELAY_MS` | `1500` |
| `FACTORY_TRACKER` | `simulation` (use `clickup` para ler o ClickUp real) |
| `FACTORY_CLICKUP_WRITES` | `false` |
| `CLICKUP_TOKEN` | token pessoal (`pk_...`) |
| `CLICKUP_API_URL` | `https://api.clickup.com/api/v2` |
| `FACTORY_REPOSITORY_PATH` | vazio: workspaces simulados. Com um caminho, um `git worktree` por ticket |
| `FACTORY_BASE_BRANCH` | `main` |
| `FACTORY_WORKTREES_PATH` | `storage/app/factory/worktrees` (precisa ficar fora do repositório) |
| `FACTORY_PULL_REQUESTS` | `false`. Com `true`, publica com commit assinado e abre a PR no GitHub |
| `FACTORY_GH_PATH` | `gh` |
| `FACTORY_AGENTS` | `simulation`. Com `cli`, roda Claude Code e Codex de verdade (exige `FACTORY_REPOSITORY_PATH`) |
| `FACTORY_AGENT_TIMEOUT_SECS` | `1800` |
| `FACTORY_GATES` | `simulation`. Com `sandbox`, roda os checks reais de `FACTORY_GATES_PATH` (exige `FACTORY_REPOSITORY_PATH`) |
| `FACTORY_GATES_PATH` | `policies/gates.json` |

## ClickUp

Com `FACTORY_TRACKER=clickup`, o worker lê a tarefa do link, todas as subtarefas em qualquer nível e as tarefas das quais elas dependem. Os critérios de aceite vêm de uma seção da descrição com o título `Critérios de aceite`, `Critérios de aceitação`, `Implementação e aceite` ou `Acceptance criteria`, ou de uma checklist com um desses nomes. Um ticket só sai da espera quando todas as tarefas que o bloqueiam estão num status de `done` da política, ou seja, depois do merge.

Links aceitos: `https://app.clickup.com/t/<id>`, `https://app.clickup.com/t/<workspace_id>/<ID-PERSONALIZADO>` ou o ID direto.

Enquanto `FACTORY_CLICKUP_WRITES` não for `true`, nada é escrito no ClickUp: as atualizações que seriam feitas vão para `storage/app/factory/clickup/dry-run-updates.jsonl`. Com a escrita ligada, o worker muda o status, cria a etiqueta no Space quando ela não existe, troca as etiquetas da automação e comenta no ticket sem notificar o autor. Os status da política precisam existir com o mesmo nome na lista do ClickUp.

## Assinatura dos commits

Os commits são assinados por uma chave GPG exclusiva, num `GNUPGHOME` próprio. A senha da chave fica num item Login do Bitwarden. Desbloqueie uma vez depois de ligar o PC:

```sh
laravel factory:unlock            # bw pede a senha mestra; a senha da chave vai para o gpg-agent
laravel factory:signing-check     # assina e verifica um commit descartável
```

O `factory:unlock` abre o cofre, lê o campo Senha do item, carrega a senha no `gpg-agent` com `gpg-preset-passphrase`, confirma a assinatura e tranca o cofre de novo. Use `--manual` para digitar a senha da chave.

A senha carregada expira pelo `max-cache-ttl` do agente (o padrão do GnuPG é 2 horas). Por isso o `gpg-agent.conf` do diretório da chave precisa conter:

```
allow-preset-passphrase
max-cache-ttl 31536000
```

Assim o desbloqueio vale até o `gpg-agent` reiniciar ou o PC desligar. Enquanto ele vale, qualquer processo do seu usuário com acesso ao socket do agente consegue assinar: agentes de IA e testes precisam rodar isolados, sem acesso ao `GNUPGHOME` da chave nem a `/run/user/<uid>/gnupg/`.

| Variável | Conteúdo |
|---|---|
| `FACTORY_SIGNING_GNUPGHOME` | diretório GPG exclusivo, permissão 0700 |
| `FACTORY_SIGNING_FINGERPRINT` | fingerprint completo da chave de assinatura |
| `FACTORY_SIGNING_BITWARDEN_ITEM` | UUID do item Login com a senha da chave |

## Worktrees e pilha

Com `FACTORY_REPOSITORY_PATH`, cada ticket ganha um worktree em `FACTORY_WORKTREES_PATH/<run-id>/<ticket>` na branch `auto/<id-do-ticket>`, e o checkout principal nunca é tocado. Os comandos git rodam sem hooks e sem herdar o ambiente do worker. Se a branch já existe num worktree, ele é reaproveitado, então uma rodada retomada ou repetida continua do ponto em que estava. Uma branch em uso no checkout principal é recusada.

Sem `--stack`, todo ticket nasce de `FACTORY_BASE_BRANCH`. Com `--stack`, as subtarefas são feitas na ordem do ClickUp, uma de cada vez, e cada branch nasce da branch do ticket anterior:

- Uma dependência registrada com um ticket anterior da sequência já é atendida pela branch de baixo. Uma dependência com um ticket posterior bloqueia, e as dependências escritas só no texto são cobertas pela ordem. Dependências de fora da sequência continuam exigindo status `done`.
- Um ticket já em `ready for review` vira a base do próximo, e um já em `done` é pulado.
- O primeiro ticket que não chega à revisão (bloqueado, falho, sem critérios ou já em desenvolvimento) para a sequência. Os seguintes vão para "Aguardando dependências" com o motivo.
- O comentário de revisão e o relatório mostram a branch e a base, para o PR apontar para a branch de baixo.

## Agentes

Com `FACTORY_AGENTS=cli`, cada etapa roda o CLI do perfil da vez, na ordem de `policies/default.json`. O `claude-work` e o `claude` usam o `claude -p`, e o `codex` usa o `codex exec`. Cada perfil entra com o próprio login, do diretório em `home` (`~/.claude-work`, `~/.claude` e `~/.codex`).

O agente roda dentro de um `bwrap` que enxerga só o worktree do ticket em `/work`, o diretório do perfil, o `/usr` e o toolchain de `policies/gates.json` (cache do NuGet e `~/.dotnet/tools`) em modo leitura. A home é vazia e o `.git` não pode ser alterado. A chave de assinatura, o token do ClickUp e o `gh` ficam de fora. A rede fica liberada, porque o CLI precisa dela para falar com a API, e isso vale também para os comandos que o agente roda no terminal.

Na implementação e na correção, o agente tem terminal: roda `dotnet build`, `dotnet test` e `dotnet ef migrations add` como os gates rodariam. Não há teclado, então um script interativo não funciona, e só os pacotes que já estão no cache do NuGet podem ser usados.

| Etapa | Pode alterar arquivos | Ferramentas do Claude | Sandbox do Codex |
|---|---|---|---|
| Implementação e correção | sim | `Read`, `Glob`, `Grep`, `Edit`, `Write`, `Bash` | `workspace-write` |
| Revisão | não | `Read`, `Glob`, `Grep` | `read-only` |

O prompt traz o ticket, o épico, os critérios de aceite, o histórico das etapas anteriores e, na correção, os erros a resolver. Na revisão, ele traz também o diff. O agente segue o `CLAUDE.md` do repositório e não faz commit, porque quem publica é a automação. A revisão precisa terminar com um bloco JSON de apontamentos. Sem esse bloco, a etapa falha em vez de aprovar.

Um limite de uso, lido do `rate_limit_event` do Claude ou das mensagens de erro do Codex, passa a vez ao próximo perfil com o histórico. Quando o CLI informa a hora de liberação, ela vira o tempo de espera daquele perfil.

Teste de fumaça com a conta real, que gasta muito pouco: `FACTORY_SMOKE_PROFILE=claude-work cargo test --test agents -- --ignored`.

## Quality gates

Com `FACTORY_GATES=sandbox`, os checks de `policies/gates.json` rodam em ordem no worktree: `dotnet restore`, `dotnet build` e `dotnet test`. Eles param no primeiro que falha. Cada check roda num `bwrap` sem rede e sem nada da máquina além do worktree e do cache `~/.nuget/packages`, montado em modo leitura. Os gates nunca executam o código dos agentes com acesso à internet nem aos seus arquivos. Um pacote novo que não esteja no cache faz o restore falhar.

Um teste que já falha na base não reprova o ticket. Na primeira falha de testes, o gate roda os mesmos checks no commit base, num worktree temporário, e guarda o resultado em `storage/app/factory/gates/<commit>.json`. Só os testes que falham na branch e passam na base contam. Um teste que falha só na branch roda mais uma vez: se passar, ele é tratado como instável e aparece no resumo, sem reprovar o ticket.

Quando um check falha, as linhas de erro vão para o agente de correção, até o limite da política.

Cancelar uma rodada no Temporal para também o que estiver rodando: cada atividade manda heartbeat a cada 15 segundos e, ao saber do cancelamento, encerra o agente ou o check em andamento.

Teste de fumaça com o .NET real (cerca de 3 minutos): `FACTORY_GATES_SMOKE_REPO=<clone> cargo test --test gates -- --ignored`. O teste cria um worktree no repositório informado, então use um clone.

## Pull requests

Com `FACTORY_PULL_REQUESTS=true`, o ticket só vai para `ready for review` depois que a PR existe. Antes disso ele já passou pela implementação, pelos quality gates e pela revisão de outro agente. A publicação:

1. junta o trabalho do agente em um único commit `FEAT-123: <nome do ticket>`, assinado com a chave de `FACTORY_SIGNING_*` (o worker não sobe se a chave estiver bloqueada; rode `laravel factory:unlock`);
2. faz `git push --force-with-lease` da branch `auto/<id>`;
3. abre a PR com `gh pr create` contra a branch de baixo da pilha (ou `FACTORY_BASE_BRANCH`), com a descrição nas seções do `.github/pull_request_template.md` (`🔍 Descrição`, `🏷️ Ticket` com o link do ClickUp, `📝 Mudanças` arquivo a arquivo, `🪄 Como testar` a partir dos critérios de aceite, `🔦 Observações` com a ordem de merge da pilha).

Se a PR da branch já existe, ela é atualizada em vez de duplicada. Sem nenhuma alteração no worktree, a publicação falha e o ticket fica bloqueado. O `gh` usa o login da sua conta (`gh auth status`).

`policies/default.json` define a ordem dos perfis, os status e etiquetas do ClickUp, o limite de correções e a espera por limite de uso.

## Estrutura

| Caminho | Conteúdo |
|---|---|
| `src/workflows/` | `NightRunWorkflow`, `TicketWorkflow`, planejamento e activities do Temporal |
| `src/services/ports.rs` | Interfaces de ClickUp, workspace, agentes, quality gates, publicação e relatório |
| `src/services/worktrees.rs` | Um `git worktree` por ticket, com base configurável para a pilha |
| `src/services/pull_requests.rs` | Commit assinado, push e PR no GitHub com o template do repositório |
| `src/services/agents.rs` | Claude Code e Codex headless, prompts e leitura do resultado |
| `src/services/gates.rs` | Quality gates offline em sandbox, com comparação contra a base |
| `src/services/sandbox.rs` | Isolamento dos agentes com bubblewrap |
| `src/services/simulation.rs` | Implementação simulada das interfaces |
| `src/services/reports.rs` | Relatório da manhã em Markdown e JSON |
| `src/services/temporal.rs` | Conexão com o Temporal e registro do worker |
| `src/console/factory.rs` | Comandos `factory:*` |
| `src/support/factory.rs` | Tipos trocados entre workflows e activities |

## Testes

```sh
cargo test
```

`tests/factory_workflows.rs` sobe um servidor Temporal local por teste (o SDK baixa o binário na primeira execução) e roda os workflows com portas falsas. `tests/planning.rs` cobre as regras de planejamento, inclusive as da pilha. `tests/worktrees.rs` cria repositórios git temporários para validar os worktrees.
