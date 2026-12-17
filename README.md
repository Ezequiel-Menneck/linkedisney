# Linkedisney

O Linkedisney guarda o perfil, a base de conhecimento e os posts no diretório de dados do usuário, independentemente da pasta em que você abre a CLI.

- macOS — `~/Library/Application Support/linkedisney`
- Linux — `$XDG_DATA_HOME/linkedisney` ou `~/.local/share/linkedisney`
- Windows — `%LOCALAPPDATA%\linkedisney`

Use `linkedisney-rust --workspace /caminho/do/projeto configure` para guardar os dados em `/caminho/do/projeto/.linkedisney`. Use a mesma opção nos demais comandos para acessar esse perfil. Em Unix, a CLI restringe o diretório a `0700` e os arquivos locais a `0600`. No Windows, o armazenamento herda as permissões da pasta pai. Ao usar um workspace no Windows, escolha uma pasta com acesso restrito à sua conta.

## Credenciais

Forneça as credenciais no ambiente ou carregue um arquivo explícito com `--env-file /caminho/privado/credenciais.env`. Restrinja o acesso a esse arquivo. Variáveis já presentes no ambiente têm precedência.

- IA — `AI_API_KEY` ou `OPENAI_API_KEY`
- Login OAuth — `LINKEDIN_CLIENT_ID` e `LINKEDIN_CLIENT_SECRET`
- Publicação — `LINKEDIN_ACCESS_TOKEN`. Defina também `LINKEDIN_AUTHOR_URN` se ainda não houver um URN nas preferências.

Se a chave de IA já estiver no `.env` do projeto, abra o Generate a partir dessa pasta com:

```sh
cargo run -- --env-file .env generate
```

Para abrir o menu principal, omita `generate`. Se você usa o binário instalado, substitua `cargo run --` por `linkedisney-rust`.

Para fazer login em um shell compatível com POSIX, capture o token sem exibi-lo no terminal. O comando grava o URN nas preferências e envia o token para stdout.

```sh
LINKEDIN_ACCESS_TOKEN="$(linkedisney-rust login --print-token)" && export LINKEDIN_ACCESS_TOKEN
```

## Importar dados antigos

Antes de usar o novo destino, indique a pasta `.linkedisney` legada que contém o banco, a configuração ou ambos.

```sh
linkedisney-rust import /caminho/do/projeto-antigo/.linkedisney
```

A importação preserva a origem, descarta as credenciais do JSON na cópia e recusa destinos existentes. Para importar em outro workspace, use `--workspace /caminho/do/novo-projeto`. Se houver erro de acesso, corrija as permissões do destino ou escolha um workspace gravável e execute a importação novamente.
