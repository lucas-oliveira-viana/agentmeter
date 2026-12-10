<div align="center">

<img src="./assets/icon.png" width="140" alt="Logo do AgentMeter" />

# AgentMeter

**Monitor passivo de consumo de cota das suas ferramentas de IA, direto na barra do Windows.**

![Plataforma](https://img.shields.io/badge/plataforma-Windows%2010%2F11-0078D4)
![Linguagem](https://img.shields.io/badge/Rust-stable-DEA584)
![UI](https://img.shields.io/badge/UI-Win32%20%2B%20Direct2D-8A2BE2)
![Login](https://img.shields.io/badge/login-nenhum-2EA043)

Uma barra flutuante e minimalista mostra quanto da cota de cada ferramenta você já usou. Sem tela de login, sem API key, sem OAuth próprio: o AgentMeter só observa as sessões que você já tem instaladas.

[Funcionalidades](#funcionalidades) •
[Providers](#providers) •
[Instalação](#instalação) •
[Uso](#uso) •
[Privacidade](#privacidade-e-segurança) •
[Arquitetura](#arquitetura) •
[FAQ](#faq)

<img src="./assets/screenshot.png" alt="AgentMeter: barra flutuante com o tooltip do Claude Code" width="680" />

</div>

## Funcionalidades

- **Um círculo por ferramenta.** O semicírculo de cima mostra a janela de 5 horas; o de baixo, a janela semanal (ou mensal, quando for o caso).
- **Cores que avisam.** Verde, amarelo, laranja e vermelho com transição suave conforme o consumo sobe. Cinza quando não há dado.
- **Detalhes ao passar o mouse.** Percentual por janela, quando renova, plano e há quanto tempo o dado foi lido.
- **Minimalista.** Só ícone e círculo ficam fixos; bordas suavizadas por transparência por pixel, arrastável para qualquer lugar da tela.
- **Zero autenticação própria.** Reaproveita a sessão que cada ferramenta já tem; ferramentas não instaladas somem da barra.
- **Último dado conhecido.** Se uma consulta falhar, o valor anterior continua visível (apagado) e o app tenta de novo com espera crescente.
- **Sem animação contínua.** O app só desenha quando algo muda; o único movimento é uma transição curta no hover.
- **CLI incluído.** `agentmeter-cli` imprime o mesmo estado no terminal ou em JSON.

## Providers

Cada ferramenta tem uma fonte diferente, e cada uma foi validada individualmente nesta máquina. Nenhuma presume que a outra expõe cota.

| Provider | Fonte de dados | Autenticação |
| --- | --- | --- |
| **Codex** | `codex app-server` oficial (`account/rateLimits/read`), com os arquivos de sessão como reserva | sessão do Codex, sem leitura de token |
| **Claude Code** | endpoint de uso da Anthropic, o mesmo que alimenta o `/usage` | token OAuth lido só em memória |
| **Antigravity** | `agy usage --json` | sessão do próprio `agy` |
| **Cursor** | API do dashboard do Cursor | token (DPAPI) decifrado só em memória |
| Gemini CLI | sem fonte de consumo conhecida | não suportado |
| GitHub Copilot | sem fonte de consumo conhecida | não suportado |

Quando uma ferramenta não oferece nenhuma fonte acessível, o provider se declara indisponível. O AgentMeter nunca inventa percentuais.

> **Atenção:** os endpoints de Claude Code e Cursor não são documentados oficialmente e podem mudar sem aviso. O provider do Codex depende do protocolo experimental do `app-server`.

### Escala de cores

| Consumo | Cor |
| --- | --- |
| 0–50% | Verde |
| 50–75% | Amarelo |
| 75–90% | Laranja |
| 90–100% | Vermelho |
| Indisponível | Cinza |

A cor é interpolada perto das fronteiras (sem saltos bruscos), calculada por uma única função e guardada em cache até o consumo mudar. A mesma função colore a barra e o tooltip.

## Instalação

Ainda não há binários publicados. Para compilar:

**Requisitos**

- Windows 10 ou 11
- [Rust](https://rustup.rs) (toolchain `stable-msvc`)
- [Build Tools do Visual Studio](https://visualstudio.microsoft.com/visual-cpp-build-tools/) com o workload de C++

```sh
cargo build --release
```

Os executáveis ficam em `target\release\`:

- `agentmeter.exe`: a barra flutuante
- `agentmeter-cli.exe`: a versão de terminal

Para iniciar com o Windows, coloque um atalho do `agentmeter.exe` na pasta `shell:startup`.

## Uso

| Ação | Como |
| --- | --- |
| Ver detalhes de uma ferramenta | passe o mouse sobre o ícone/círculo |
| Mover a barra | arraste |
| Minimizar | passe o mouse na barra e clique no botão de traço que aparece acima do canto direito: ela some e fica um ícone na bandeja (ícones ocultos) |
| Restaurar | clique no ícone da bandeja (clique direito: Mostrar ou Sair) |
| Fechar | botão X que aparece junto do de minimizar, ou botão direito sobre a barra |

O tooltip abre abaixo da barra e passa para cima automaticamente quando não há espaço (por exemplo, perto da barra de tarefas).

### CLI

```sh
agentmeter-cli              # uma leitura, em texto
agentmeter-cli --json       # uma leitura, em JSON
agentmeter-cli --watch      # atualiza a cada 30 segundos
```

## Privacidade e segurança

- O app **não grava nem altera** nenhum arquivo das ferramentas: o acesso é somente leitura.
- **Nenhum token é copiado, persistido ou registrado.** Claude Code e Cursor exigem um token para consultar a API; ele é lido, usado numa única chamada e descartado. O AgentMeter não renova tokens: se a sessão expirar, mostra o último dado até você abrir a ferramenta.
- Nenhuma consulta consome cota de IA. São leituras de limites, nunca prompts.
- Chamadas de rede: apenas `api.anthropic.com` e `api2.cursor.sh` (feitas pelo próprio AgentMeter), além do que `codex` e `agy` já fazem por conta própria quando consultados.
- Nada é enviado a servidores do projeto: não há servidor, telemetria nem conta.

## Arquitetura

```
Sessões existentes  →  Providers (somente leitura)  →  Engine (cache em memória)  →  UI nativa
(CLI / Desktop)         um adaptador por ferramenta      último dado + backoff         Win32 + Direct2D
```

Cada provider encapsula como obtém seus dados; o resto do app não sabe de onde eles vêm.

```rust
pub trait UsageProvider: Send + Sync {
    fn id(&self) -> ProviderId;
    fn detect(&self) -> ProviderStatus;
    fn usage(&self) -> Result<Usage, ProviderError>;
}

pub enum ProviderStatus {
    NotInstalled,
    NotAuthenticated,
    Available,
    Unsupported,
}
```

```
src/
├── model.rs        tipos e o contrato UsageProvider
├── engine.rs       cache em memória, último dado conhecido e backoff
├── http.rs         cliente HTTPS mínimo sobre o WinHTTP do Windows
├── providers/      codex, claude, agy, cursor e adaptadores passivos
├── main.rs         agentmeter-cli
└── bin/agentmeter.rs   a barra (Win32 + Direct2D, janelas em camadas)
```

### Adicionando um provider

1. Crie `src/providers/<nome>.rs` implementando `UsageProvider`.
2. Prefira interfaces oficiais e dados locais. Rode consultas pesadas em segundo plano e com cache.
3. Se não existir fonte de consumo acessível, retorne `ProviderError::Unavailable`: nunca estime.
4. Registre o provider em `src/providers/mod.rs` e, para aparecer na barra, adicione o logo em `assets/`.

## FAQ

**Por que o Codex mostra "renovada" e dado antigo às vezes?**
Se o `app-server` do Codex não responder, o provider recorre aos arquivos de sessão, que só se atualizam quando você usa o Codex.

**Por que o Antigravity ou o Cursor não aparecem?**
Ferramentas não instaladas ou sem sessão autenticada são ocultadas automaticamente.

**Quanta memória usa?**
Em torno de 50 MB de working set, a maior parte vinda do Direct2D e do DirectWrite.

**Funciona em macOS ou Linux?**
Não. A interface usa Win32 e Direct2D, e o acesso às credenciais usa o DPAPI do Windows.

## Licença

[MIT](./LICENSE)

## Créditos dos logos

Os símbolos de OpenAI, Claude, Antigravity e Cursor são marcas de seus respectivos donos e aparecem apenas para identificar cada ferramenta.
