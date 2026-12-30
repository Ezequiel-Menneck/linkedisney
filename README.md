# Linkedisney

Crie e refine posts do LinkedIn com IA no terminal. Você pode configurar seu perfil editorial, manter uma base de conhecimento e salvar rascunhos para revisar antes de publicar.

## Instalação

Use Rust e Cargo 1.100.1, versão usada no CI, e um compilador C para construir o SQLite incluído no projeto. No macOS, instale as ferramentas de linha de comando do Xcode. No Linux, instale um compilador C e o linker da distribuição. No Windows com a toolchain MSVC, use as ferramentas de build do Visual Studio para C++.

Na raiz do repositório, instale e confira o comando:

```sh
cargo install --path . --locked
linkedisney --help
```

O executável se chama `linkedisney`. Na instalação padrão do Cargo, ele fica em `~/.cargo/bin` ou `%USERPROFILE%\.cargo\bin`. Inclua esse diretório no `PATH` se o comando estiver indisponível. Para rodar direto do código-fonte, use `cargo run --locked -- --help`.

## Referência de comandos

Use `linkedisney` se o executável estiver no `PATH`. Na raiz do projeto, você também pode trocar `linkedisney` por `cargo run --` ou por `./target/release/linkedisney` depois de rodar `cargo build --release --locked`. O `--` em `cargo run --` separa as opções do Cargo das opções do app.

| Comando | O que faz |
| --- | --- |
| `linkedisney` | Abre a tela Hoje, com rascunhos recentes e o próximo envio ativo. |
| `linkedisney configure` | Abre o perfil editorial e a Base de fatos, preferências e referências de voz. Também mostra a configuração de IA e LinkedIn em uso. |
| `linkedisney generate` | Abre a conversa com a IA para criar e revisar posts. Use **Enter** para enviar, **Ctrl+E** ou **Ctrl+F** para abrir a prévia e **Ctrl+O** para abrir um post salvo. |
| `linkedisney post` | Abre a lista de posts para revisar, editar, excluir, agendar ou publicar manualmente. Use **S** para agendar e **P** para publicar mediante confirmação. |
| `linkedisney login --print-token` | Abre o navegador para autorizar o app no LinkedIn. Emite o token para você colocar em `LINKEDIN_ACCESS_TOKEN` e informa o valor de `LINKEDIN_AUTHOR_URN` no terminal. Use também para renovar o token. |
| `linkedisney run-due` | Tenta publicar todos os agendamentos ativos que já venceram e encerra. É o comando que o cron chama e funciona com a interface fechada. |
| `linkedisney activate-schedule 42` | Ativa o envio automático do agendamento já existente de ID `42`. Se o horário já passou, o próximo `run-due` pode enviá-lo. |
| `linkedisney reconcile-published 42` | Depois de confirmar no LinkedIn que o post pendente foi publicado, marca o ID local `42` como publicado sem fazer outro envio. Se tiver a identificação remota, acrescente `--linkedin-post-id urn:li:share:123`. |
| `linkedisney log-path` | Mostra o caminho absoluto do log usado pelo app. |
| `linkedisney --help` ou `linkedisney help` | Lista os comandos e as opções. Use `linkedisney login --help` ou `linkedisney help login` para ver a ajuda de um comando específico. |
| `linkedisney --version` | Mostra a versão do executável. |

### Tela Hoje

Use **↑/↓** para selecionar um dos oito rascunhos mais recentes e **Enter** para continuar a conversa a partir do texto salvo. Em terminais largos, a prévia acompanha a seleção. **N** começa um post. Os atalhos **2** (rascunhos), **3** (agenda), **4** (publicados) e **5** (perfil e conexões) abrem as telas de trabalho. **?** mostra a ajuda.

Em **Hoje** e **Rascunhos**, selecione um rascunho e pressione **D** para excluí-lo. Na tela **Rascunhos**, o atalho também funciona com o detalhe aberto. Pressione **Enter** para confirmar a exclusão definitiva ou **Esc** para cancelar.

A agenda mostra o último início registrado de `run-due` no workspace e quantos envios ativos estão vencidos. A lista se atualiza enquanto aberta. Selecione um agendamento só local e pressione **A** para ativá-lo mediante confirmação. Para um envio reservado, confira primeiro o LinkedIn e aguarde o término da tentativa. **V** confirma localmente uma publicação já verificada e **U** permite recuperar uma reserva abandonada.

A publicação manual roda em segundo plano. Você pode percorrer a lista e as abas durante o envio. A tela aguarda o resultado antes de permitir a saída.

### Opções globais

- `--env-file ARQUIVO` escolhe o arquivo de configuração. Por exemplo, `cargo run -- --env-file .env login --print-token`. Sem a opção, o app procura o `.env` na pasta atual.
- `--workspace DIRETÓRIO` guarda o banco e os logs em `DIRETÓRIO/.linkedisney`. Use o mesmo workspace na interface, no login e no cron para acessar os mesmos dados.

## Configuração da IA

No macOS e Linux, copie o modelo versionado se ainda não tiver um `.env`:

```sh
cp -n .env.local .env
chmod 600 .env
```

No Windows, copie `.env.local` para `.env` e guarde-o em uma pasta com acesso restrito à sua conta. Preencha `AI_API_KEY` no arquivo privado. Este exemplo usa uma chave fictícia:

```dotenv
AI_API_KEY=chave-ficticia
AI_BASE_URL=https://api.openai.com/v1
AI_MODEL=gpt-4o-mini
```

`AI_BASE_URL` e `AI_MODEL` são opcionais. Os valores no exemplo são os padrões. Para outro provedor, informe a URL base de uma API compatível com Chat Completions, sem acrescentar `/chat/completions`.

A CLI lê o `.env` do diretório atual. `--env-file ARQUIVO` substitui esse arquivo. Para cada variável, um valor já definido no ambiente tem precedência sobre o arquivo. Depois de carregar a configuração, a aplicação prefere `AI_API_KEY` e recorre a `OPENAI_API_KEY` quando a primeira está vazia ou ausente. As abas **IA** e **LinkedIn** em **Configure** exibem a configuração em uso. Reabra a CLI após alterá-la.

## Gerar e salvar sem publicar

1. Abra `linkedisney configure`. Na aba **Perfil**, use **Enter** para editar e confirmar o campo, **Esc** para cancelar a edição e **Ctrl+S** para salvar. Use **Tab** para acessar a aba **Base**, onde **A** adiciona fatos, **P** adiciona preferências, **R** adiciona referências de voz e **T** edita temas. Preferências sem tema valem para todos os posts. As temáticas têm prioridade quando se aplicam ao pedido, com preferência pelas mais recentes.
2. Abra `linkedisney generate`, escreva o pedido e pressione **Enter**. Continue a conversa para refinar o texto. **Ctrl+T** envia o texto atual como novo tema e reinicia o contexto da conversa. Perguntas e comentários da IA aparecem na conversa, separados da prévia do post.
3. Use **Ctrl+E** ou **Ctrl+F** para abrir a prévia. Se houver variantes, escolha com **←/→**. Pressione **Enter** para editar, **Ctrl+S** para aplicar e **Esc** para cancelar a edição. Na prévia, **Ctrl+F** salva o rascunho. Ao refinar um post agendado, o padrão é criar uma cópia como rascunho. **Ctrl+R** permite substituir o texto agendado após confirmação. **Esc** volta e **Ctrl+O** abre um post salvo.
4. Abra `linkedisney post` para revisar o rascunho. Use **Enter** para abrir o detalhe, **E** para editar e **Esc** no editor para escolher entre salvar e descartar. O envio manual exige **P** e confirmação.

A meta editorial é de 1.800 caracteres. A prévia permite revisar o texto manualmente. Ao salvar um rascunho gerado, o app guarda o briefing e os IDs dos fatos selecionados para retomar o contexto nas próximas revisões.

### Dados enviados ao provedor de IA

Ao enviar um pedido, a aplicação envia as instruções editoriais, o briefing, a versão selecionada para revisão, o histórico recente da conversa, os campos editoriais do perfil, fatos selecionados por relevância, preferências aplicáveis e trechos de exemplos de escrita. Referências de voz cadastradas na Base têm prioridade. A seleção automática usa posts publicados. Se o texto ultrapassar a meta editorial, o pedido de revisão também inclui a resposta longa. A chave de IA autentica essas requisições. As credenciais do LinkedIn são usadas nas chamadas de login e publicação ao LinkedIn. Confira o perfil, a Base e os posts antes de enviar informações que deseja manter privadas.

## Login e publicação no LinkedIn

Preencha `LINKEDIN_CLIENT_ID` e `LINKEDIN_CLIENT_SECRET` do aplicativo registrado. Habilite **Sign In with LinkedIn using OpenID Connect** e **Share on LinkedIn**. Cadastre o callback padrão `http://localhost:6555/callback` ou configure `LINKEDIN_REDIRECT_URI` com a mesma URL HTTP local que registrou.

Em um shell compatível com POSIX, capture o token sem exibi-lo no terminal:

```sh
LINKEDIN_ACCESS_TOKEN="$(linkedisney login --print-token)" && export LINKEDIN_ACCESS_TOKEN
```

Autorize no navegador, aguarde a confirmação no terminal e configure `LINKEDIN_AUTHOR_URN` com o valor informado. `LINKEDIN_API_VERSION` permite ajustar a versão mensal da API. O login salva a expiração no SQLite, vinculada ao hash do token. Use o mesmo workspace no login e na publicação. Se o token vencer, faça novo login e atualize `LINKEDIN_ACCESS_TOKEN` no ambiente ou no `.env`.

## Armazenamento local

O perfil, a Base, os posts, o contexto dos rascunhos e os metadados de expiração ficam em `linkedisney.db`. A aplicação escreve diagnósticos em `linkedisney.log` e pode rotacioná-lo para `linkedisney.log.1`. O diretório padrão independe da pasta em que você abre a CLI:

- macOS — `~/Library/Application Support/linkedisney`
- Linux — `$XDG_DATA_HOME/linkedisney` ou `~/.local/share/linkedisney`
- Windows — `%LOCALAPPDATA%\linkedisney`

Use `linkedisney --workspace /caminho/do/projeto configure` para guardar os arquivos em `/caminho/do/projeto/.linkedisney`. Repita a opção nos demais comandos que usam esses dados. O `.env` continua sendo escolhido pelo diretório atual ou por `--env-file`. Em Unix, a CLI restringe o diretório a `0700` e os arquivos locais a `0600`. No Windows, escolha um workspace com permissões de acesso restritas.

Para descobrir qual arquivo a instância usa, rode `linkedisney log-path` com o mesmo `--workspace` da TUI, caso tenha usado essa opção. Em um shell POSIX, acompanhe o arquivo com `tail -F "$(linkedisney log-path)"`.

## Agendamento de posts

Na aba **Post**, use **S** para escolher uma data futura no horário local. O horário é salvo em UTC. Para enviar agendamentos vencidos, rode `run-due`, que funciona com a TUI fechada. Deixar a TUI aberta também requer uma execução externa do comando. O log registra o agendamento, a ativação, a quantidade de itens vencidos e o resultado do processamento.

Agendamentos criados antes da função de envio automático aparecem como **[só local]**. Confira o conteúdo e o horário antes de ativar cada um. Se o horário já venceu, o próximo `run-due` poderá enviar o post assim que ele for ativado. Os caminhos e o ID abaixo são exemplos fictícios.

```sh
linkedisney --workspace /caminho/do/projeto activate-schedule 42
linkedisney --workspace /caminho/do/projeto --env-file /caminho/privado/.env run-due
```

Para executar a cada minuto em um sistema com cron, adicione uma entrada ao crontab da sua conta. Use caminhos absolutos e o mesmo workspace da TUI. Se usa o diretório de dados padrão, omita `--workspace` nos dois lugares.

```cron
* * * * * /caminho/linkedisney --workspace /caminho/do/projeto --env-file /caminho/privado/.env run-due
```

O comando valida as credenciais antes de reservar o lote. Conteúdo vazio, texto acima do limite e recusas HTTP 413 ou 422 pausam o agendamento e preservam a data. Revise o texto e use `activate-schedule` ou reagende para voltar a enviar.

O comando tenta os posts ativos que venceram até o início da execução. Se o resultado do envio for incerto, o post permanece reservado. Confira o LinkedIn antes de liberar a reserva. Se o post já estiver publicado, use `reconcile-published 42` com o mesmo workspace e, se disponível, informe `--linkedin-post-id` com o identificador da publicação. O comando atualiza apenas o SQLite. Se o post estiver ausente, use **U** na TUI para liberar uma reserva abandonada. Agendamentos recuperados voltam como **[só local]** e exigem nova ativação.
