# Rush

Navegador desktop leve, com **motor de renderização próprio escrito do zero em Rust**.
Multiplataforma (Windows, Linux e macOS; sem mobile por enquanto), compacto e
pensado para gastar pouca memória e nenhuma CPU quando ocioso.

A interface segue a filosofia do Zen: abas verticais numa barra lateral, quase
nenhum ornamento, a página num cartão de cantos arredondados e um modo
compacto que esconde a barra (ela reaparece ao encostar o mouse na borda esquerda).

> Estado: **protótipo (fase 2 do plano)**. Renderiza HTML e CSS modernos
> (Tailwind v4, flex, grid, posicionamento, gradientes, imagens e SVG) com o
> motor próprio. O motor JavaScript próprio (`rush-js`) está em construção:
> o parser já lê todo o JS dos sites de referência, mas ainda não executa
> código. Veja [Limitações](#limitações) e o [ADR 0004](docs/adr/0004-javascript.md).

## O que é próprio e o que não é

| Camada | Implementação |
|---|---|
| Parser HTML (tokenizador + árvore) | **próprio** (`rush-html`) |
| DOM em arena | **próprio** (`rush-dom`) |
| Parser CSS, seletores, media queries, cores | **próprio** (`rush-css`) |
| Cascata, herança, `var()`, `calc()`, `@layer`, aninhamento | **próprio** (`rush-style`) |
| Layout (bloco, inline, listas, tabelas, flex, grid, `position`) | **próprio** (`rush-layout`) |
| Rasterizador (cantos, gradientes, imagens, texto, recorte) | **próprio** (`rush-paint`) |
| SVG (caminhos, formas, traços) | **próprio** (`rush-svg`) |
| Fontes web: WOFF/WOFF2 (inflate e Brotli), fontes variáveis, kerning | **próprio** (`rush-font`) |
| Sombras, `filter`, `backdrop-filter`, `transform` 2D | **próprio** (`rush-layout` + `rush-paint`) |
| JavaScript (léxico e parser ES2024; VM em construção) | **próprio** (`rush-js`) |
| Interface (abas, barra de endereço, ícones) | **própria**, desenhada pelo rasterizador do Rush |
| Abas, histórico, barra de endereço | **próprio** (`rush-core`) |
| Leitura/rasterização de glifos TrueType | `fontdue` (atrás da porta `GlyphSource`) |
| HTTP | `ureq` (atrás da porta `ResourceLoader`) |
| PNG, JPEG, GIF, WebP | `image` (atrás da porta `ImageDecoder`) |
| TLS e certificados | TLS **do sistema operacional** (SChannel / Security.framework / OpenSSL) |
| Janela e eventos | `winit` + `softbuffer` |

Criptografia própria está fora de questão por segurança. Fontes, rede e janela
ficam atrás de interfaces (portas) e podem ser trocadas sem mexer no motor.
Detalhes em [docs/adr](docs/adr).

## Requisitos

- Rust estável 1.80 ou mais novo.
- **Windows**: toolchain MSVC (`x86_64-pc-windows-msvc`) com o Visual Studio
  ou as Build Tools (carga "Desenvolvimento para desktop com C++"). O toolchain
  GNU também compila, mas para gerar executáveis precisa do `dlltool` do
  MinGW-w64 no PATH (o rustup não o inclui).
- **Linux**: `libssl-dev` e `pkg-config` (TLS do sistema) e bibliotecas de X11/Wayland.
- **macOS**: nada além do Xcode Command Line Tools.

### Instalar o Rust no Windows

```powershell
winget install Rustlang.Rustup
```

```powershell
rustup default stable-x86_64-pc-windows-msvc
```

## Compilar, rodar e testar

```powershell
cargo run -p rush                       # abre na página inicial
cargo run -p rush -- example.com        # abre um endereço
cargo run -p rush --release             # build otimizado (LTO, binário enxuto)
cargo test --workspace                  # testes de todos os crates
cargo fmt --all; cargo clippy --workspace
```

Para depurar o motor sem janela, há um modo que grava a página num PNG:

```powershell
cargo run -p rush --release -- --shot https://example.com pagina.png 1280 800
```

Com a variável `RUSH_NET_LOG=1`, cada requisição é listada com o tempo gasto.

O binário de release fica em `target/release/rush(.exe)`.

## Atalhos

| Atalho | Ação |
|---|---|
| `Ctrl L` / `F6` | barra de endereço |
| `Ctrl T` | nova aba |
| `Ctrl W` | fechar aba |
| `Ctrl Tab` / `Ctrl Shift Tab` | próxima / anterior |
| `Alt ←` / `Alt →` | voltar / avançar |
| `F5` / `Ctrl R` | recarregar |
| `Ctrl B` | modo compacto |
| `Ctrl` + clique, clique do meio | abrir link em nova aba |
| `Espaço`, `PgUp/PgDn`, setas, `Home/End` | rolagem |

## Estrutura

```text
apps/rush          aplicação desktop (janela, eventos, interface estilo Zen)
crates/
  rush-gfx         primitivas: cor, geometria, fonte, display list, portas de texto
  rush-dom         DOM em arena (NodeId u32)
  rush-html        tokenizador + construtor de árvore HTML
  rush-css         tokenizador + parser CSS, seletores, media queries, cores
  rush-style       cascata e estilos computados
  rush-layout      layout → display list + áreas de link
  rush-svg         rasterizador de SVG
  rush-font        fontes web: WOFF/WOFF2, instâncias de fontes variáveis, kerning
  rush-js          motor JavaScript (léxico, parser; VM em construção)
  rush-paint       rasterizador por software
  rush-engine      fachada do motor, portas ResourceLoader e ImageDecoder
  rush-core        abas, histórico, interpretação da barra de endereço
  rush-net         adaptador de rede (HTTP + TLS do sistema, file://)
  rush-text        adaptador de fontes (sistema + web, escolha de face CSS, caches limitados)
  rush-image       adaptador de imagens (PNG, JPEG, GIF, WebP)
docs/              arquitetura, ADRs e design da interface
```

## Limitações

- **Sem JavaScript.** Sites que dependem de JS aparecem incompletos: o Rush
  mostra o HTML que o servidor manda (em Next.js e afins, a primeira tela).
  Conteúdo que só o JS preenche (preços, listas carregadas depois) fica vazio.
  Animações de entrada com `opacity: 0` inline são mostradas já no estado final.
- Sem floats, sombras, `filter`/`backdrop-filter`, `transform` além de
  `translate`, `clip-path`, máscaras, animações ou fontes web (usa as fontes
  do sistema).
- Imagens AVIF e ICO não são decodificadas.
- Formulários são desenhados mas ainda não aceitam digitação nem envio.
- Sem cookies, cache HTTP, downloads, favoritos ou histórico persistente.
- Processo único com threads; ainda sem sandbox nem isolamento por site (ADR 0005).
- Sem área de transferência na barra de endereço (colar URL ainda não funciona).

## Próximos passos

Ver [docs/roadmap.md](docs/roadmap.md).
