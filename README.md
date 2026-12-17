# Linkedisney

O Linkedisney guarda o perfil, a base de conhecimento e os posts no diretório de dados do usuário, independentemente da pasta em que você abre a CLI.

- macOS — `~/Library/Application Support/linkedisney`
- Linux — `$XDG_DATA_HOME/linkedisney` ou `~/.local/share/linkedisney`
- Windows — `%LOCALAPPDATA%\linkedisney`

Use `linkedisney-rust --workspace /caminho/do/projeto configure` para guardar os dados em `/caminho/do/projeto/.linkedisney`. Use a mesma opção nos demais comandos para acessar esse perfil. Em Unix, a CLI restringe o diretório a `0700` e os arquivos locais a `0600`. No Windows, o armazenamento herda as permissões da pasta pai. Ao usar um workspace no Windows, escolha uma pasta com acesso restrito à sua conta.

## Configuração no .env

Copie o exemplo versionado para um arquivo privado e preencha as variáveis que você usa.

```sh
cp -n .env.local .env
chmod 600 .env
cargo run -- generate
```

A CLI carrega o `.env` do diretório atual. Use `--env-file /caminho/privado/.env` para indicar outro arquivo. Variáveis já presentes no ambiente têm precedência.

- IA — `AI_API_KEY` ou `OPENAI_API_KEY`, com `AI_BASE_URL` e `AI_MODEL` opcionais.
- Login OAuth — `LINKEDIN_CLIENT_ID` e `LINKEDIN_CLIENT_SECRET`.
- Publicação — `LINKEDIN_ACCESS_TOKEN` e `LINKEDIN_AUTHOR_URN`. A versão da API pode ser ajustada com `LINKEDIN_API_VERSION`.

As abas IA e LinkedIn de Configure mostram os valores em uso. Para alterá-los, edite o `.env` e reabra a CLI. Perfil, Base e posts ficam no SQLite.

Para capturar o token sem exibi-lo no terminal, use um shell compatível com POSIX. O login mostra o `LINKEDIN_AUTHOR_URN` para você colocar no `.env`.

```sh
LINKEDIN_ACCESS_TOKEN="$(linkedisney-rust login --print-token)" && export LINKEDIN_ACCESS_TOKEN
```

O login abre o navegador após reservar a porta de callback. Cadastre no aplicativo LinkedIn a URL `http://localhost:6555/callback` ou configure `LINKEDIN_REDIRECT_URI` com a mesma URL HTTP local cadastrada. Após autorizar no navegador, aguarde a confirmação no terminal.

O login salva a validade do token no SQLite do workspace, vinculada ao hash do token. Use o mesmo `--workspace` no login e na publicação. Se o token vencer, faça novo login e atualize `LINKEDIN_ACCESS_TOKEN` no ambiente ou no `.env`.

## Agendamento de posts

Na aba **Post**, use **S** para escolher uma data futura no horário local. O horário é salvo em UTC. O envio requer uma execução de `run-due`, que pode rodar com a TUI fechada.

Agendamentos gravados antes desta versão aparecem como **[só local]**. Confira o conteúdo e o horário de cada post antes de ativá-lo. Se o horário já venceu, o próximo `run-due` poderá enviar o post assim que ele for ativado.

```sh
linkedisney-rust --workspace /caminho/do/projeto activate-schedule 42
linkedisney-rust --workspace /caminho/do/projeto --env-file /caminho/privado/.env run-due
```

Para rodar a cada minuto, instale o executável e adicione uma entrada ao crontab da sua conta. Use caminhos absolutos e o mesmo workspace que você abriu na TUI. Se usa o diretório de dados padrão, omita `--workspace` em ambos.

```cron
* * * * * /caminho/linkedisney-rust --workspace /caminho/do/projeto --env-file /caminho/privado/.env run-due
```

O comando tenta os posts ativos que venceram até o início da execução. Se uma tentativa ficar com resultado incerto, o post permanece reservado. Confira o LinkedIn antes de reconciliar. Se o post já estiver publicado, use `reconcile-published 42` com o mesmo workspace e, se disponível, informe `--linkedin-post-id urn:li:share:123`. O comando só atualiza o SQLite. Se o post estiver ausente, use **U** na TUI para liberar uma reserva abandonada. Agendamentos recuperados voltam como **[só local]** e exigem nova ativação.
