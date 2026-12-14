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
laravel factory:comments <link-da-pr>            # lista as threads de revisão abertas
laravel factory:comments <link-da-pr> --all      # agente trata todas
laravel factory:comments <link-da-pr> --thread <id> --thread <id>   # só as escolhidas
```

Repita `--task` para incluir outras tarefas. Use `--run-id` para escolher o identificador. Um ID já usado é recusado. Se o worker parar no meio da rodada, basta iniciá-lo de novo: o Temporal retoma do ponto em que parou. O histórico fica no volume `temporal-data`.

Ctrl+C (ou `SIGTERM`) para o worker: ele deixa de pegar tarefas, dá 10 s às activities em andamento e cancela as que não terminaram, encerrando o agente ou o gate que estiver rodando. A etapa cancelada é repetida pelo Temporal quando um worker voltar, como numa queda. Um segundo Ctrl+C sai na hora.

O `systemd-inhibit` impede que a máquina suspenda enquanto o worker roda, mas a tela continua bloqueando normalmente. Sem ele, uma suspensão no meio da noite congela o agente que estiver rodando. Ao acordar, o Temporal dá aquela tentativa como perdida, porque o heartbeat parou, e começa outra, que continua do que já está no worktree: a rodada não se perde, mas as horas de suspensão sim. Fora do systemd, rode só `laravel factory:worker`.

O relatório e os eventos simulados do ClickUp ficam em `storage/app/factory/`.

### O relatório da manhã

Cada rodada grava `storage/app/factory/runs/<run-id>/report.md` e `report.json`. O Markdown traz:

- **Prontas para revisão:** link da PR, branch e base, resumo dos testes, correções usadas e todos os achados da revisão, inclusive os de severidade `low` e `info`, que não bloqueiam, e os das revisões anteriores, que uma correção já atendeu.
- **Bloqueios:** o motivo completo, os achados da última revisão e o histórico de etapas (implementação, quality gates, revisão, correção e publicação), com o perfil e o resultado de cada uma.
- **Aguardando dependências:** os tickets que esperam outra tarefa, com o motivo.
- **Uso dos agentes:** uma linha por perfil, com execuções, limites atingidos, tokens, custo e tempo.

O `report.json` tem os mesmos dados completos (`steps` e `findings` de cada ticket), para quem quiser processá-los.

## Traces (OpenTelemetry)

Cada ticket vira um trace. A raiz é `factory.ticket`, e há um span por tentativa de cada etapa: `factory.agent.execute`, `factory.quality_gates.run`, `factory.change.publish`, `factory.workspace.prepare` e `factory.tracker.update`. A rodada tem um trace próprio, `factory.run`, com o `report.write` e links para os tickets.

Os atributos ficam em `factory.*`: rodada, ticket, perfil e papel do agente, tentativa, resultado, gates, quantidade de achados (total e bloqueantes) e uso (tokens, custo, tempo). Prompt, diff, transcript, texto do ticket e mensagens de erro nunca entram. Um span com falha diz só que falhou, e o erro completo fica no log do worker.

Para ver no Grafana local (Tempo):

```sh
docker compose --profile observability up -d   # Grafana em http://localhost:3000, OTLP em 4318
OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318 laravel factory:worker
```

No Grafana, abra Explore → Tempo e busque por `{ name = "factory.ticket" }` ou pelo atributo `factory.run_id`. Para o Datadog, aponte `OTEL_EXPORTER_OTLP_ENDPOINT` para um Datadog Agent com OTLP habilitado (`http://localhost:4318`). Para outro serviço OTLP/HTTP, use `OTEL_EXPORTER_OTLP_HEADERS` para a chave.

Sem `OTEL_EXPORTER_OTLP_ENDPOINT` (ou com `OTEL_SDK_DISABLED=true`), nada é exportado e o Laravel segue com o comportamento padrão. Os IDs são derivados da rodada e do ticket, então tentativas repetidas e workers diferentes caem no mesmo trace. A raiz do ticket é enviada quando o relatório é escrito, com o início e o fim gravados pelo workflow. Até lá, as etapas já aparecem no Tempo, só que sem o span pai.

## Painel

```sh
npm install && npm run build         # uma vez, e depois de mudar o frontend (ou npm run dev:vite)
cargo run                            # http://127.0.0.1:8000
```

O painel mostra as rodadas, o ticket e a etapa em andamento, qual agente está trabalhando, o uso de cada perfil (execuções, limites atingidos, tokens, custo e tempo, além dos cooldowns ativos), as PRs abertas pela fábrica, os achados da revisão e o transcript de cada etapa de agente, com o prompt enviado e o stderr. As páginas de rodada, de ticket e de transcript se atualizam sozinhas enquanto há algo em andamento.

- **Rodada em andamento:** lida por query no Temporal. Precisa do `factory:worker` de pé.
- **Rodada encerrada:** lida do `report.json` em `FACTORY_ARTIFACTS_PATH`. Se o arquivo não estiver ali, o resultado do workflow é lido do histórico do Temporal, sem precisar do worker.
- **Temporal:** cada rodada, e cada ticket que chegou a rodar, tem um link para o seu workflow na UI do Temporal, montado a partir de `TEMPORAL_UI_URL` e `TEMPORAL_NAMESPACE`.
- **Transcripts:** lidos de `FACTORY_ARTIFACTS_PATH/runs/<run-id>/transcripts/`. O painel só abre arquivos dentro do diretório da própria rodada.

**O painel não tem login.** Além de ler, ele inicia rodadas (tela de tarefas) e rodadas de comentários (página de comentários da PR). Ele mostra código, diffs e saídas de comando do repositório-alvo, então escuta só em `127.0.0.1` (o padrão do `laravel serve`). Não defina `SERVER_HOST=0.0.0.0` nem o exponha por proxy. Ele não usa banco: com `SESSION_DRIVER=cookie` e `CACHE_STORE=memory` (o padrão do `.env.example`), a web sobe sem o Postgres. O `APP_KEY` precisa estar preenchido (`laravel key:generate`), porque a sessão em cookie é cifrada.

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
| `CLICKUP_SPRINT_FOLDERS` | vazio. IDs das pastas dos squads, separados por vírgula, para a tela "Minhas tarefas" |
| `FACTORY_REPOSITORY_PATH` | vazio: workspaces simulados. Com um ou mais caminhos separados por `;`, um `git worktree` por ticket no repositório do ticket (veja "Vários repositórios") |
| `FACTORY_BASE_BRANCH` | `main`. Um repositório da lista pode trocar a sua com `caminho@branch` |
| `FACTORY_WORKTREES_PATH` | `storage/app/factory/worktrees` (precisa ficar fora de todos os repositórios) |
| `FACTORY_PULL_REQUESTS` | `false`. Com `true`, publica com commit assinado e abre a PR no GitHub |
| `FACTORY_GH_PATH` | `gh` |
| `FACTORY_AGENTS` | `simulation`. Com `cli`, roda Claude Code e Codex de verdade (exige `FACTORY_REPOSITORY_PATH`) |
| `FACTORY_AGENT_TIMEOUT_SECS` | `1800` |
| `FACTORY_GATES` | `simulation`. Com `sandbox`, roda os checks reais de `FACTORY_GATES_PATH` (exige `FACTORY_REPOSITORY_PATH`) |
| `FACTORY_GATES_PATH` | `policies/gates.json` |
| `OTEL_SERVICE_NAME` | `ai-software-factory` no `.env.example` (sem ele, `APP_NAME`) |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | vazio: sem traces. Com uma URL, exporta OTLP/HTTP (`/v1/traces` é acrescentado) |

## ClickUp

Com `FACTORY_TRACKER=clickup`, o worker lê a tarefa do link, todas as subtarefas em qualquer nível e as tarefas das quais elas dependem. Os critérios de aceite vêm de uma seção da descrição com o título `Critérios de aceite`, `Critérios de aceitação`, `Implementação e aceite` ou `Acceptance criteria`, ou de uma checklist com um desses nomes. Um ticket só sai da espera quando todas as tarefas que o bloqueiam estão num status de `done` da política, ou seja, depois do merge.

Links aceitos: `https://app.clickup.com/t/<id>`, `https://app.clickup.com/t/<workspace_id>/<ID-PERSONALIZADO>` ou o ID direto.

Enquanto `FACTORY_CLICKUP_WRITES` não for `true`, nada é escrito no ClickUp: as atualizações que seriam feitas vão para `storage/app/factory/clickup/dry-run-updates.jsonl`. Com a escrita ligada, o worker muda o status, cria a etiqueta no Space quando ela não existe, troca as etiquetas da automação e comenta no ticket sem notificar o autor. Os status da política precisam existir com o mesmo nome na lista do ClickUp.

## Assinatura dos commits

Toda PR aberta pela fábrica tem um único commit assinado com GPG, que aparece como **Verified** no GitHub. A assinatura serve para duas coisas:
- **Origem:** o revisor sabe que o commit saiu da automação, e não de alguém usando o seu nome.
- **Integridade:** sabe também que o conteúdo não mudou depois da assinatura.

Muitos repositórios exigem commits assinados na proteção de branch.

### Por que uma chave exclusiva

A fábrica assina sozinha, de madrugada, sem ninguém para digitar senha. Para isso a senha da chave precisa ficar carregada no `gpg-agent` a noite toda. Se fosse a sua chave pessoal, qualquer processo com acesso ao agente poderia assinar em seu nome durante esse tempo. Por isso a automação usa:

- **uma chave só para ela**, num `GNUPGHOME` próprio (permissão 0700), separado do seu `~/.gnupg`;
- **um `gpg-agent` próprio**, o daquele diretório, onde só essa chave fica desbloqueada;
- **a senha guardada no Bitwarden**, para não ficar em arquivo nem no `.env`.

Os agentes de IA e os testes rodam em sandbox, sem acesso a esse `GNUPGHOME` nem ao socket do agente (`/run/user/<uid>/gnupg/`). Assim, mesmo com a chave desbloqueada, um agente não consegue assinar nada.

### Configurar uma vez

1. Crie o diretório e a chave. A identidade **precisa** estar no formato `Nome <email>`, com o e-mail entre `< >`. Sem os sinais, o GitHub não reconhece o e-mail e os commits aparecem como *Unverified*.

   ```sh
   export GNUPGHOME=~/.local/share/factory/gnupg
   mkdir -p "$GNUPGHOME" && chmod 700 "$GNUPGHOME"
   gpg --quick-generate-key "Automação <voce@exemplo.com>" ed25519 sign 2y
   gpg --list-secret-keys --with-colons | awk -F: '/^fpr/ {print $10; exit}'   # fingerprint
   ```

2. Permita que a senha seja carregada de fora e que dure a noite toda. Sem o `max-cache-ttl`, ela expira em 2 horas, que é o padrão do GnuPG, e o `factory:unlock` recusa a configuração:

   ```sh
   printf 'allow-preset-passphrase\nmax-cache-ttl 31536000\n' >> "$GNUPGHOME/gpg-agent.conf"
   gpg-connect-agent reloadagent /bye
   ```

3. Cadastre a chave pública no GitHub. O e-mail da chave precisa estar verificado na sua conta:

   ```sh
   gpg --armor --export <fingerprint> > automacao.asc
   gh auth refresh -h github.com -s admin:gpg_key
   gh gpg-key add automacao.asc -t "AI Software Factory"
   ```

4. Guarde a senha da chave no campo **Senha** de um item do tipo **Login** no Bitwarden, faça `bw login` uma vez e pegue o UUID do item (`bw get item "<nome>" | jq -r .id`).

5. Preencha o `.env`:

   | Variável | Conteúdo |
   |---|---|
   | `FACTORY_SIGNING_GNUPGHOME` | o diretório do passo 1 |
   | `FACTORY_SIGNING_FINGERPRINT` | o fingerprint completo, com 40 caracteres |
   | `FACTORY_SIGNING_BITWARDEN_ITEM` | o UUID do item do passo 4 |

### Desbloquear depois de ligar o PC

```sh
laravel factory:unlock            # bw pede a senha mestra; a senha da chave vai para o gpg-agent
laravel factory:signing-check     # assina e verifica um commit descartável
```

O `factory:unlock`:
1. abre o cofre e lê a senha do item;
2. carrega a senha no `gpg-agent` do diretório com `gpg-preset-passphrase`;
3. assina e verifica um commit de teste;
4. tranca o cofre de novo.

Se a verificação falhar, a senha é descarregada do agente. Use `--manual` para digitar a senha da chave em vez de ler do Bitwarden.

O desbloqueio vale até o `gpg-agent` reiniciar ou o PC desligar. Com `FACTORY_PULL_REQUESTS=true`, o `factory:worker` faz a mesma verificação ao subir e se recusa a iniciar se a chave estiver bloqueada. Assim, a rodada não descobre de madrugada que não consegue publicar.

### Como a publicação assina

Na etapa de publicação, a fábrica:

1. junta todo o trabalho do ticket desde a base num commit `<ID>: <nome do ticket>`, com o link do ticket no corpo;
2. assina passando a configuração só naquele comando (`git -c user.signingkey=<fingerprint>! -c commit.gpgsign=true -c gpg.program=...`), sem mexer no git config do repositório nem no seu;
3. usa como `gpg.program` um wrapper que chama `gpg --batch --no-tty --pinentry-mode error`, para que uma chave bloqueada **falhe** em vez de abrir uma janela de senha que ninguém vai ver;
4. confere com `git verify-commit` que a assinatura é válida e é dessa chave, e só depois faz o push.

Se a branch já tem um único commit assinado pela chave e nada mudou, ele é reaproveitado. Por isso repetir a publicação não gera commits novos.

O autor do commit é o `user.name` e o `user.email` do git do repositório-alvo. Para o GitHub mostrar *Verified*, esse e-mail precisa ser um dos e-mails da chave e estar verificado na conta.

### Quando aparece "Unverified"

| Motivo no GitHub | Causa | Como resolver |
|---|---|---|
| `bad_email` | O e-mail do autor não está entre os UIDs da chave | `gpg --quick-add-uid <fingerprint> "Nome <email>"` |
| `no_user` | O e-mail do autor não pertence a nenhuma conta do GitHub | Adicione e verifique o e-mail na conta, ou mude o `user.email` do repositório-alvo |
| A chave aparece sem e-mails em Settings › SSH and GPG keys | A identidade foi criada sem `< >` | Mesmo comando, com o e-mail entre `< >` |
| `unverified_email` | O e-mail da chave não está verificado na conta | Verifique o e-mail no GitHub |
| `unknown_key` | A chave pública não está cadastrada | `gh gpg-key add` |

Depois de alterar os UIDs, exporte a chave de novo, apague a entrada antiga no GitHub e cadastre a nova. O GitHub reavalia os commits já enviados, então não é preciso reassinar nem fazer force-push.

## Iniciar pelo painel

A tela **Minhas tarefas** (`/tasks`) lista as tarefas abertas atribuídas ao dono do `CLICKUP_TOKEN` na sprint vigente de cada pasta de `CLICKUP_SPRINT_FOLDERS`. A sprint vigente é a lista da pasta cujas datas de início e fim contêm agora. Marque as tarefas, escolha "Em pilha" se quiser, e clique em **Iniciar trabalho**: o painel inicia a mesma rodada do `factory:run` e abre a página dela. O worker precisa estar rodando. A coluna **Rodadas** mostra as últimas rodadas de que cada tarefa participou, com o status dela em cada uma e link para a página do ticket na rodada; uma tarefa com PR aberta pela fábrica ganha o selo "PR aberta" e o link **Comentários**.

## Worktrees e pilha

Com `FACTORY_REPOSITORY_PATH`, cada ticket ganha um worktree em `FACTORY_WORKTREES_PATH/<run-id>/<ticket>` na branch `auto/<id-do-ticket>`, e o checkout principal nunca é tocado. Os comandos git rodam sem hooks e sem herdar o ambiente do worker. Se a branch já existe num worktree, ele é reaproveitado, então uma rodada retomada ou repetida continua do ponto em que estava. Uma branch em uso no checkout principal é recusada.

Sem `--stack`, todo ticket nasce de `FACTORY_BASE_BRANCH`. Com `--stack`, as subtarefas são feitas na ordem do ClickUp, uma de cada vez, e cada branch nasce da branch do ticket anterior:

- Uma dependência registrada com um ticket anterior da sequência já é atendida pela branch de baixo. Uma dependência com um ticket posterior bloqueia, e as dependências escritas só no texto são cobertas pela ordem. Dependências de fora da sequência continuam exigindo status `done`.
- Um ticket já em `ready for review` vira a base do próximo, e um já em `done` é pulado.
- O primeiro ticket que não chega à revisão (bloqueado, falho, sem critérios ou já em desenvolvimento) para a sequência. Os seguintes vão para "Aguardando dependências" com o motivo.
- O comentário de revisão e o relatório mostram a branch e a base, para o PR apontar para a branch de baixo.
- Com vários repositórios, cada um tem a sua sequência: um ticket só se empilha sobre o anterior do mesmo repositório, e uma parada num repositório não para os outros.

## Vários repositórios

`FACTORY_REPOSITORY_PATH` aceita uma lista separada por `;`:

```
FACTORY_REPOSITORY_PATH=/caminho/webapi-receivables-advance;/caminho/webapi-financial-instruments@develop
```

- O nome de cada repositório é o nome da pasta, em minúsculas (`webapi-financial-instruments`). Dois repositórios com o mesmo nome são recusados.
- Uma pasta que não é repositório vale por todos os checkouts principais dentro dela, em ordem de nome. Worktrees ligados (com arquivo `.git`) e pastas sem git ficam de fora. Um repositório listado também por conta própria mantém a sua posição e a sua branch: `/caminho/webapi-receivables-advance;/caminho` deixa o `webapi-receivables-advance` como padrão e traz o resto. Com uma pasta inteira, aponte `FACTORY_WORKTREES_PATH` para uma pasta fora de todos os repositórios.
- `@<branch>` troca a base daquele repositório. Sem ele, vale `FACTORY_BASE_BRANCH`.
- O primeiro da lista é o padrão.
- Um ticket escolhe o repositório pela etiqueta `repo:<nome>` no ClickUp. Sem etiqueta no ticket, vale a do pai mais próximo que tiver uma, então etiquetar o épico cobre as subtarefas. Sem etiqueta em nenhum nível, o ticket vai para o repositório padrão.
- Uma etiqueta que não está na lista, ou duas etiquetas `repo:` no mesmo ticket, bloqueiam o ticket no planejamento, antes de qualquer agente rodar.
- Os gates comparam os testes com a base do próprio repositório do ticket. Os checks de `policies/gates.json` são os mesmos para todos.
- O `factory:run` manda a lista para a rodada, e o worker monta os worktrees com a dele. Os dois precisam ler o mesmo `.env`: reinicie o worker depois de mudar a lista.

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

### Transcripts

Cada execução de agente guarda a conversa inteira, e não só o resumo final, em `FACTORY_ARTIFACTS_PATH/runs/<run-id>/transcripts/<task-id>/`:

| Arquivo | Conteúdo |
|---|---|
| `03-review-claude.jsonl` | O stream bruto do CLI (`stream-json` do Claude, `--json` do Codex): pensamento, mensagens, ferramentas, comandos e resultado |
| `03-review-claude.prompt.md` | O prompt enviado ao agente |
| `03-review-claude.stderr.log` | O stderr do CLI |

O prefixo é o índice da etapa no ticket, seguido do papel e do perfil. O `.jsonl` é escrito enquanto o agente trabalha, então dá para acompanhar uma etapa em andamento com `tail -f`. Quando o Temporal repete a activity, a nova tentativa grava `03-review-claude.retry-2.*` e a anterior fica intacta.

O caminho do `.jsonl` e o uso da execução (tokens, cache, custo, turnos e duração, lidos do evento `result` do Claude ou dos `turn.completed` do Codex) ficam no passo do ticket, no `report.json`. Quem grava os arquivos é o worker, fora do sandbox: o agente nunca enxerga o diretório de artifacts. Os transcripts podem conter trechos do código e das saídas de comandos do repositório-alvo, então trate esse diretório como o próprio repositório. Na simulação, cada etapa grava um transcript curto e um uso fictício.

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

## Resolver comentários da revisão

Numa PR aberta pela fábrica, um agente pode tratar os comentários dos revisores. Pelo painel, abra **Comentários** no card da PR, na linha da tarefa em **Minhas tarefas** (`/tasks`, onde a tarefa com PR da fábrica ganha o selo "PR aberta") ou em **Resolver comentários da revisão** na página do ticket, marque as threads, ou **Selecionar todos**, e clique em **Resolver selecionados**. Pelo console, `laravel factory:comments <link-da-pr>` lista as threads abertas com o id de cada uma; `--thread <id>` (repetível) ou `--all` inicia a rodada.

Só entram threads de revisão (comentários de linha) não resolvidas, as únicas que o GitHub deixa resolver. A rodada é o `CommentsWorkflow`:

1. traz o worktree da branch `auto/<id>` para o estado do `origin` (descarta sobras de uma rodada anterior que não terminou e faz fast-forward; uma branch local que divergiu do remoto é erro);
2. o agente recebe o ticket, o diff da PR e as threads escolhidas, corrige o que procede e, para cada thread, responde `fixed` ou `declined` com uma justificativa;
3. os quality gates rodam de novo, com correções dentro de `max_corrections`;
4. a mudança sobe como **um novo commit assinado por cima** (`FEAT-123: ajustes da revisão`), com `push` sem force: o revisor vê só o que mudou desde a revisão. Se a branch andou no `origin` durante a rodada, o push é recusado;
5. cada thread recebe a resposta do agente. Só as `fixed` são resolvidas; as `declined` ficam abertas para a pessoa decidir;
6. o ticket recebe um comentário no ClickUp com o resumo, sem mudar status nem etiquetas.

Se o agente não concluir ou os gates seguirem falhando, nenhuma thread é respondida e nada é enviado. Só uma rodada por PR roda de cada vez. A página de comentários mostra a última rodada, com as etapas, os transcripts e as respostas dadas. Com `FACTORY_PULL_REQUESTS=false`, as threads vêm de `review_threads` em `tickets/simulation.json`.

`policies/default.json` define a ordem dos perfis, os status e etiquetas do ClickUp, o limite de correções e a espera por limite de uso.

## Estrutura

| Caminho | Conteúdo |
|---|---|
| `src/workflows/` | `NightRunWorkflow`, `TicketWorkflow`, `CommentsWorkflow`, planejamento e activities do Temporal |
| `src/services/ports.rs` | Interfaces de ClickUp, workspace, agentes, quality gates, publicação e relatório |
| `src/services/worktrees.rs` | Um `git worktree` por ticket, no repositório do ticket, com base configurável para a pilha |
| `src/services/repositories.rs` | Leitura de `FACTORY_REPOSITORY_PATH` (lista separada por `;`, base opcional com `@`) |
| `src/services/pull_requests.rs` | Commit assinado, push e PR no GitHub com o template do repositório |
| `src/services/reviews.rs` | Threads de revisão no GitHub: leitura, novo commit assinado, resposta e resolução |
| `src/services/comments.rs` | Início de uma rodada de comentários, usado pelo painel e pelo `factory:comments` |
| `src/services/agents.rs` | Claude Code e Codex headless, prompts, leitura do resultado e do uso, transcript ao vivo |
| `src/services/transcripts.rs` | Arquivos de transcript por etapa e leitura do stream do Claude e do Codex em entradas legíveis |
| `src/services/gates.rs` | Quality gates offline em sandbox, com comparação contra a base |
| `src/services/sandbox.rs` | Isolamento dos agentes com bubblewrap |
| `src/services/simulation.rs` | Implementação simulada das interfaces |
| `src/services/reports.rs` | Relatório da manhã em Markdown e JSON |
| `src/services/temporal.rs` | Conexão com o Temporal e registro do worker |
| `src/services/telemetry.rs` | Traces: spans das etapas, raiz do ticket e da rodada, exportador OTLP |
| `src/console/factory.rs` | Comandos `factory:*` |
| `src/services/dashboard.rs` | Leitura das rodadas para o painel e o `factory:status`: queries no Temporal e `report.json` |
| `src/http/handlers/dashboard.rs`, `resources/js/pages/Dashboard/` | Painel em Inertia + React |
| `src/support/factory.rs` | Tipos trocados entre workflows e activities |

## Testes

```sh
cargo test
```

`tests/dashboard.rs` monta um diretório de artifacts temporário e testa as páginas do painel, inclusive a recusa de transcripts fora da rodada; o frontend é checado com `npm run types:check` e `npm run check`. `tests/factory_workflows.rs` sobe um servidor Temporal local por teste (o SDK baixa o binário na primeira execução) e roda os workflows com portas falsas. `tests/planning.rs` cobre as regras de planejamento, inclusive as da pilha. `tests/worktrees.rs` cria repositórios git temporários para validar os worktrees. `tests/reviews.rs` faz o mesmo com um `gh` falso e uma chave GPG descartável para validar a rodada de comentários.
