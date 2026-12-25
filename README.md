<p align="center">
  <img src="rush-logo.svg" alt="Rush" width="120">
</p>

# Rush

Navegador desktop leve, com **motor de renderização e motor JavaScript
próprios, escritos do zero em Rust**.

O objetivo é abrir a web moderna como o Chrome e o Firefox abrem, gastando
menos memória e nenhuma CPU quando ocioso. O Rush não é um fork nem uma
"casca" sobre o Chromium, o WebKit ou o Gecko: HTML, CSS, layout, pintura,
fontes e JavaScript são implementados aqui.

> **In English:** Rush is a lightweight desktop web browser with its own
> rendering engine and its own JavaScript engine, written from scratch in
> Rust. It is not based on Chromium, WebKit or Gecko. The project is
> experimental; docs and code comments are in Portuguese. Licensed under
> the Mozilla Public License 2.0.

## Estado

**Experimental.** O Rush já abre sites reais com React, Next.js e Tailwind,
mas ainda erra em muitas páginas e não está pronto para uso diário.

- **Plataforma:** Windows 10/11 é a única testada continuamente. Parte do
  código já tem caminhos para Linux e macOS, sem garantia de compilar.
- **JavaScript:** o `rush-js` passa em cerca de 80% do
  [test262](https://github.com/tc39/test262) oficial (39 077 de 49 069 casos).
- **Identidade:** o Rush se apresenta como Rush (User-Agent e Client Hints).
  Ele não finge ser o Chrome: quando um site quebra, a correção é implementar
  o padrão web que falta, não imitar outro navegador.

Situação em 22 de dezembro de 2026.

**Já funciona**

- Abas verticais, fixadas e arrastáveis, espaços de trabalho, favoritos,
  histórico, downloads, permissões por site e atalhos configuráveis.
- Nova aba com busca, atalhos (os seus e os sites mais visitados) e as abas da
  última vez, montada só com o que está no computador.
- Abas esquecidas dormem para poupar memória, menos as com som, texto digitado,
  envio em curso ou ferramentas abertas.
- Várias janelas (abas vão de uma para outra sem recarregar), janela privada
  que não grava nada, e uma instância só por perfil: um link clicado em outro
  programa abre na janela que já existe.
- Barra de endereço com abas, favoritos, histórico e busca juntos, completar
  no campo e aviso de endereço que imita outro site. Faz contas e conversões,
  busca por atalhos seus (`yt` e `Tab`) e, só se você ligar, mostra sugestões
  do buscador.
- Corretor ortográfico do Windows nos campos de texto: o que você escreve não
  sai do computador.
- A interface inteira pelo teclado (`F6` anda entre as áreas), com o alto
  contraste e o movimento reduzido do Windows valendo nela e nas páginas.
- Registro como navegador do Windows (Configurações → "Tornar padrão") e
  instalador por usuário, sem administrador.
- Se o Rush cair, ele oferece as abas de volta; se uma página travar, você
  escolhe esperar ou encerrar. O registro de falhas fica só no computador.
- Foco na página: a janela não tem barra de título. Uma faixa com endereço e
  botões da janela desce quando o mouse encosta no topo; `Ctrl B` esconde
  também a barra lateral.
- Personalização: tema claro ou escuro, cor de destaque, densidade, lado da
  barra e papel de parede, com ícones próprios animados.
- Imprimir e salvar como PDF, com pré-visualização e texto pesquisável.
- Bloqueador de anúncios e rastreadores, modo leitura com voz (`F9`) e leitor
  de PDF na própria aba.
- Senhas e endereços num cofre cifrado do perfil (`Ctrl Shift L`): o Rush oferece
  salvar depois do login, preenche só quando você escolhe no menu do campo, gera
  senhas fortes e importa e exporta CSV.
- Importar favoritos e histórico do Chrome, Edge, Brave, Opera, Vivaldi e Firefox,
  com prévia e desfazer.
- Ferramentas de desenvolvedor (`F12`): elementos e estilos, console, fontes com
  depurador, rede, armazenamento, desempenho e tela responsiva.
- Captura de tela (`Ctrl Shift S`): elemento, área livre, área visível ou a página
  inteira, para copiar ou baixar em PNG.
- Troca de página rápida: a conexão abre ao apertar o mouse, o CSS é pedido
  assim que o HTML começa a chegar, os estilos são calculados em vários núcleos e
  uma linha no topo da página mostra que o clique valeu.
- Voltar e avançar com a página no ponto em que estava, inclusive em sites que
  trocam de tela sem recarregar, e links para seções (`#sumário`, `:target`). O que
  você preencheu volta também, menos senhas, cartões e campos com
  `autocomplete="off"`.
- Localizar na página: acha a frase mesmo quando ela muda de estilo ou de linha no
  meio, com ou sem acento, com opções de maiúsculas e palavra inteira.
- WebAssembly, WebGL 1 e 2, IndexedDB, Service Worker, MSE e WebCrypto
  (AES, RSA, curvas elípticas, HMAC, HKDF e PBKDF2, tudo pela CNG do Windows).
- Imagens animadas (GIF, WebP e APNG), que param fora da tela, e o ícone de
  cada site na aba (PNG, ICO, SVG).
- Edição de texto rico (`contenteditable`), com desfazer, colar formatado e
  editores como o CKEditor.
- Campos de formulário completos, com calendário, relógio e seletor de cor
  próprios: datas, horas, cores, listas, menus com grupos, arquivos e
  `form.reset()`.
- Tema escuro nos sites que o oferecem (`prefers-color-scheme`,
  `color-scheme`, `light-dark()`): segue o tema do Rush ou o que você escolher em
  Configurações → Aparência, sem recarregar a página.
- Páginas da direita para a esquerda (árabe, hebraico) e propriedades lógicas
  do CSS.
- `<iframe>` vivos, cada um no seu processo isolado e travado na origem dele
  ([ADR 0005](docs/adr/0005-modelo-de-processos.md)).
- As regras de segurança que o site manda valem: Content Security Policy (com
  nonce, hash e `strict-dynamic`), `integrity`, `nosniff` e `Referrer-Policy`.
  Falta o `sandbox` da CSP no documento da aba, `report-to` e Trusted Types.
- Diálogos de página (`alert`, `confirm`, `prompt`) num cartão do Rush que diz
  qual site está falando, sem prender as outras abas, e aviso antes de sair de
  uma página com algo por salvar (`beforeunload`).
- Menu do botão direito para links, imagens, vídeos, texto selecionado e campos,
  também dentro de `<iframe>`, e na barra de endereço ("Colar e ir"). O site pode
  pôr o menu dele no lugar; `Shift`+botão direito mostra o do Rush.
- Arrastar e soltar nas páginas (HTML5), também entre `<iframe>`: listas que se
  reordenam, links, imagens e texto selecionado. Arquivos do Windows vão para a
  página que os aceita ou para o campo de arquivo; senão, abrem numa aba. Colar
  leva também imagem e texto formatado. Arrastar para outro programa ainda não.
- Todos os ponteiros do CSS (`grab`, `not-allowed`, `zoom-in`, `none`…); os que
  o Windows não tem são desenhados pelo Rush. Imagens em `cursor: url()` não são
  usadas: vale a palavra que vem depois delas.
- Dicas com o ponteiro parado: o `title` das páginas, o nome e o atalho dos
  botões de ícone e os títulos de abas que não couberam.
- Salvar a página como está na tela: o HTML e uma pasta com os estilos,
  imagens e fontes, sem os scripts; imagens, PDFs e textos são baixados. Um
  site com `Ctrl S` próprio continua com ele.
- Links de e-mail, telefone e aplicativos (`mailto:`, `tel:`, `zoommtg:`)
  abrem no programa do Windows depois de um cartão que diz qual site pediu; um
  script sozinho não abre nada, e esquemas perigosos nunca saem do navegador.
- Login HTTP `Basic` de sites e de proxy, guardado só na memória e só para o
  endereço que pediu. `Digest` e NTLM ainda não.
- Componentes web: shadow DOM com slots, `:host`, `::slotted()` e folhas
  adotadas.
- Controles próprios em `<video controls>` e `<audio controls>`: linha do tempo
  com o trecho já carregado, volume, velocidade, tela cheia e teclado (espaço,
  setas, `M`, `F`, `C`). Num vídeo estreito, some primeiro o menos importante.
- Vídeo e som de arquivo único (MP4, WebM, MP3, WAV, FLAC) começam a tocar com
  o cabeçalho e um pouco de dados; o resto chega tocando, por faixas quando o
  servidor aceita, inclusive ao pular adiante. O vídeo de WebM e de MP4 que
  não é H.264 precisa do `ffmpeg` instalado.
- Legendas de `<track>` (WebVTT) e as que a página cria (`addTextTrack`), com
  menu para escolher. O arquivo de outra origem segue o CORS.
- Picture-in-picture: o vídeo numa janela pequena, sempre por cima, que segue
  ao trocar de aba e ao minimizar. Vídeo protegido não abre nela.
- Vídeo protegido: Clear Key e o PlayReady do Windows (veja a Netflix em
  [Limitações](#limitações-conhecidas)).

**Em andamento**

- Correções de JavaScript, layout e SVG a partir de uma varredura de 51 sites
  comparados com o Edge (`python tools/varredura.py SAIDA`).

**Na fila**

- Leitores de tela (UI Automation) e tradução. Cartões no preenchimento automático.
- WebRTC, Web Audio, composição por GPU, HTTP/3, extensões e atualização
  automática.

O detalhe de cada frente está em [docs/plano-completo.md](docs/plano-completo.md).

## O que é próprio e o que não é

| Camada | Implementação |
|---|---|
| Parser HTML e DOM em arena | próprio (`rush-html`, `rush-dom`) |
| Parser CSS, seletores, media e container queries | próprio (`rush-css`) |
| Cascata, herança, `var()`, `calc()`, `@layer`, aninhamento, animações | próprio (`rush-style`) |
| Layout: bloco, inline, tabelas, flexbox, grid (com áreas nomeadas), colunas, `position`, scroll-snap | próprio (`rush-layout`) |
| Rasterização por CPU: texto, gradientes, sombras, `filter`, máscaras, `transform` | próprio (`rush-paint`) |
| SVG e Canvas 2D | próprio (`rush-svg`, `rush-canvas`) |
| WebGL 1 e 2 | próprio, por CPU (`rush-webgl`, [ADR 0013](docs/adr/0013-webgl.md)) |
| Fontes web (WOFF/WOFF2 com inflate e Brotli), fontes variáveis, moldagem de texto | próprio (`rush-font`) |
| Unicode: bidi (UAX #9), quebra de linha (UAX #14), grafemas (UAX #29) | próprio (`rush-unicode`) |
| JavaScript: parser, bytecode, VM, coletor de lixo, módulos ES, realms | próprio (`rush-js`) |
| DOM e Web APIs: eventos, `fetch`, XHR, WebSocket, Workers, Web Crypto, MSE, XPath | próprio (`rush-webapi`) |
| Rede: HTTP/1.1, HTTP/2 (HPACK), cookies, cache, CORS, HSTS, proxy | próprio (`rush-net`) |
| Bloqueador de anúncios e rastreadores (sintaxe Adblock Plus/uBlock) | próprio (`rush-filter`, [ADR 0014](docs/adr/0014-bloqueador.md)); as listas são baixadas quando você liga |
| Modo leitura (`F9`; o ícone só aparece em artigos) | próprio (`rush-reader`: extração, HTML limpo, tempo de leitura; `about:reader`) |
| Privacidade: DNS sobre HTTPS, cookies de terceiros por site, links sem `utm_*`/`fbclid`/`gclid` | próprio (`rush-net`, [ADR 0016](docs/adr/0016-privacidade-na-rede.md)); desligados de fábrica |
| Leitor de PDF: miniaturas, sumário, busca, seleção, senha, impressão | próprio (`rush-pdfview`, [ADR 0015](docs/adr/0015-leitor-de-pdf.md)); cifra pela CNG do Windows |
| Cofre de senhas e endereços | formato próprio (`rush-vault`, [ADR 0017](docs/adr/0017-cofre-de-senhas.md)); chave pela DPAPI e AES-GCM pela CNG do Windows |
| Leitura do histórico de outros navegadores (SQLite, com WAL) | própria, só leitura (`apps/rush/src/import/sqlite.rs`) |
| Demux de MP4 e MP4 fragmentado | próprio (`rush-media`) |
| Processos isolados com sandbox e protocolo próprio entre eles | próprio (`rush-ipc`, `rush-sys`) |
| Impressão: `@media print`, `@page`, paginação, escritor de PDF vetorial (texto pesquisável) | próprio (`rush-engine::print`, `rush-pdf`); impressoras pelo GDI do Windows |
| Interface (abas verticais, barra de endereço, ícones) | própria, desenhada pelo próprio motor |
| TLS e certificados | TLS do sistema operacional (`native-tls`: SChannel no Windows) |
| Vídeo H.264 | Media Foundation do Windows (`rush-codec`) |
| Áudio | `symphonia` |
| PNG, JPEG, GIF, WebP, BMP, ICO | `image` |
| Rasterização de glifos TrueType | `fontdue`, `ttf-parser` |
| Criptografia da Web (`crypto.subtle`) | CNG do Windows |
| Alocador de memória | `mimalloc` |
| Janela e eventos | `winit` + `softbuffer` |

Criptografia própria está fora de questão. As bibliotecas externas ficam
atrás de interfaces (portas) e podem ser trocadas sem mexer no motor; veja o
[ADR 0002](docs/adr/0002-dependencias-nas-bordas.md).

## Baixar

Para Windows 10/11 de 64 bits, na
[página de versões](https://github.com/thalysm/rush/releases):

- `rush-<versão>-setup.exe` instala só para o usuário atual, sem administrador.
- `rush-<versão>-windows-x64.zip` roda sem instalar: extraia e abra o `rush.exe`.

O executável ainda não tem assinatura digital, então o Windows pode avisar que o
editor é desconhecido. O `SHA256SUMS.txt` de cada versão serve para conferir o arquivo.

## Compilar e rodar

Requisitos:

- Rust estável 1.80 ou mais novo.
- No Windows, o toolchain MSVC (`x86_64-pc-windows-msvc`) com o Visual Studio
  ou as Build Tools (carga "Desenvolvimento para desktop com C++").

Para instalar o Rust no Windows:

```powershell
winget install Rustlang.Rustup
```

```powershell
rustup default stable-x86_64-pc-windows-msvc
```

Para compilar e abrir um site:

```powershell
cargo run --release -p rush -- https://example.com
```

O binário fica em `target/release/rush.exe`.

### Instalador

```powershell
python tools/instalador.py
```

Gera em `target/instalador` o `rush-<versão>-setup.exe`, que instala, atualiza e
remove só para o usuário atual, sem administrador, e o `.zip` que roda sem instalar.

### Sem janela

O modo `--shot` grava a página num PNG; é o jeito mais rápido de depurar o
motor:

```powershell
cargo run --release -p rush -- --shot https://example.com pagina.png 1280 800 --js --js-ms 4000
```

`--pdf <url> <saida.pdf>` salva a página como PDF pela mesma paginação do
`Ctrl P` (opções `--paper A4|Letter|…`, `--landscape`, `--margins none|minimum`,
`--scale 100`, `--backgrounds`, `--no-headers`, `--pages 1-3`, `--png <prefixo>`
para conferir cada página em PNG e `--printer "<nome>"` para mandar as mesmas
páginas a uma impressora do Windows).

`--icon-sheet <prefixo>` rasteriza os ícones da interface (1×, 1,25×, 1,5× e 2×,
estados e quadros das animações) e uma barra lateral de exemplo em PNGs, para
conferir o desenho sem abrir a janela.

Variáveis de ambiente úteis:

| Variável | Efeito |
|---|---|
| `RUSH_JS=0` | desliga o JavaScript |
| `RUSH_PROFILE=` (vazio) | perfil limpo, sem cookies nem cache |
| `RUSH_DARK=1` | nos comandos sem janela, a página vê a preferência pelo tema escuro |
| `RUSH_CONTRAST=1` | finge o alto contraste do Windows, sem mudar o sistema |
| `RUSH_REDUCED_MOTION=1` | finge o movimento reduzido |
| `RUSH_NET_LOG=1` | lista cada requisição com o tempo gasto |
| `RUSH_SINGLE_PROCESS=1` | roda a página na mesma thread, sem isolamento |
| `RUSH_UI_SCRIPT=<arquivo>` | conduz a janela por um roteiro, sem tomar o mouse (`apps/rush/src/app/script.rs`) |
| `RUSH_PAGES_DIR=<pasta>` | só em debug: lê o painel do `F12` do disco (`apps/rush/src/pages`), sem recompilar |

### Testes

```powershell
cargo test --workspace
```

```powershell
cargo clippy --workspace --release
```

Para rodar o test262 oficial no `rush-js`, veja `crates/rush-js/tools/t262.py`.

## Atalhos

| Atalho | Ação |
|---|---|
| `Ctrl L` | barra de endereço |
| `F6` / `Shift F6` | próxima área da janela / anterior: endereço, abas, favoritos, espaços, rodapé e página |
| setas, `Tab`, `Enter`, `Delete`, tecla Menu | nessas áreas: andar, abrir, fechar a aba, menu do botão direito |
| `Ctrl N` / `Ctrl Shift N` | nova janela / nova janela privada |
| `Ctrl T` / `Ctrl Shift T` | nova aba / reabrir a última fechada |
| `Ctrl W` | fechar aba |
| `Ctrl Tab` / `Ctrl Shift Tab` | próxima / anterior |
| `Ctrl Shift A` | buscar abas, em todas as janelas |
| `Alt F` | menu principal |
| `Alt ←` / `Alt →` | voltar / avançar |
| `F5` / `Ctrl R` | recarregar |
| `Ctrl F5` / `Ctrl Shift R` | recarregar sem usar nada do que está guardado |
| `Ctrl F` / `F3` | procurar na página / próxima ocorrência |
| `Ctrl +` / `Ctrl -` / `Ctrl 0`, ou `Ctrl`+roda | zoom do site (lembrado; a lista fica em Configurações > Conteúdo) |
| `Shift`+roda | rolar para o lado |
| botões laterais do mouse | voltar / avançar |
| `Ctrl Shift S` | capturar a tela |
| `F12` / `Ctrl Shift I` | ferramentas de desenvolvedor |
| `Ctrl D` | favoritar a página |
| `Ctrl H` / `Ctrl J` | histórico / downloads |
| `Ctrl Shift L` | senhas e endereços |
| `F6` com a oferta de salvar senha aberta | leva o teclado até ela |
| `Ctrl ,` | configurações |
| `Ctrl B` | modo compacto (esconde a barra lateral) |
| `F11` | tela cheia |
| `Ctrl U` | ver o código-fonte |
| `Ctrl S` | salvar a página (completa ou só o HTML) |
| `Ctrl O` | abrir um arquivo do computador |
| `Ctrl Shift V` | colar sem formatação |
| `Ctrl P` | imprimir ou salvar como PDF (pré-visualização) |
| tecla Menu / `Shift F10` | menu do botão direito no elemento com o foco |
| `Esc` | parar o carregamento |

Nos links: `Ctrl`+clique ou botão do meio abre em segundo plano,
`Ctrl Shift`+clique na frente e `Shift`+clique em outra janela. Fora de um
link, o botão do meio rola a página.

A maioria pode ser trocada em Configurações → Atalhos de teclado.

## Estrutura

```text
apps/rush          aplicação desktop: janela, interface, processos
apps/rush-setup    instalador por usuário (Windows)
crates/
  rush-gfx         primitivas: cor, geometria, fonte, display list
  rush-html        tokenizador e construtor de árvore HTML
  rush-dom         DOM em arena
  rush-css         parser CSS, seletores, media queries, cores
  rush-style       cascata, estilos computados, animações
  rush-layout      layout → display list
  rush-paint       rasterizador por CPU
  rush-svg         SVG
  rush-canvas      Canvas 2D
  rush-webgl       WebGL 1 e 2 (compilador GLSL ES e rasterizador por CPU)
  rush-font        fontes web, fontes variáveis, moldagem de texto
  rush-unicode     bidi, quebra de linha, grafemas
  rush-js          motor JavaScript
  rush-wasm        WebAssembly
  rush-wat         texto do WebAssembly (WAT) para os testes
  rush-webapi      DOM e Web APIs expostos ao rush-js
  rush-engine      fachada do motor e portas (rede, imagens)
  rush-core        abas, histórico, barra de endereço
  rush-net         rede (HTTP/1.1, HTTP/2, TLS do sistema, cookies, cache)
  rush-csp         Content Security Policy, `integrity` e `Referrer-Policy`
  rush-filter      bloqueador: listas de filtros e índice de regras
  rush-reader      modo leitura: acha o artigo e o reescreve em HTML limpo
  rush-vault       cofre de senhas e endereços
  rush-storage     armazenamento persistente (IndexedDB, Cache API)
  rush-text        fontes do sistema e escolha de face
  rush-image       imagens (PNG, JPEG, GIF, WebP, BMP, ICO)
  rush-media       demux de MP4
  rush-codec       decodificação de vídeo
  rush-cdm         EME: Clear Key e ponto de encaixe de CDMs
  rush-mfplayer    PlayReady e vídeo protegido pelo Media Foundation
  rush-ipc         protocolo entre processos
  rush-pdf         escritor de PDF próprio (e verificador estrutural)
  rush-pdfview     leitor de PDF: estrutura, filtros, fontes, imagens e desenho
  rush-sys         processos, sandbox, memória compartilhada e impressoras do sistema
docs/              arquitetura, decisões (ADRs), design e roadmap
```

As decisões de arquitetura estão em [docs/adr](docs/adr) e o plano em
[docs/roadmap.md](docs/roadmap.md).

## Limitações conhecidas

- Muitos sites ainda aparecem com diferenças em relação ao Chrome e ao Firefox.
- `<object>` e `<embed>` mostram imagens ou o conteúdo de reserva; documentos e
  PDF dentro deles, não.
- Páginas com animação contínua ainda gastam bem mais CPU do que deveriam:
  35 a 56% de um núcleo nos dois sites de referência com a página parada
  (antes da última rodada, cerca de 70%). Medida feita com a máquina ocupada.
- SVG: faltam filtros, `<textPath>` e `<image>` com endereço da rede.
- Sem GPU: a pintura é por CPU, de propósito
  ([ADR 0006](docs/adr/0006-renderizacao-por-cpu.md)).
- WebGL roda na CPU: cenas leves vão bem, PBR e jogos em tela cheia ficam
  abaixo de 60 fps; sem MSAA nem texturas comprimidas por enquanto.
- `Intl`: en-US e pt-BR são do próprio motor; os outros idiomas e os fusos vêm
  do Windows (10 versão 1903 em diante). `Intl.Segmenter` ainda não existe.
- Eventos de transição (`transitionend`...) só saem nas propriedades que o Rush
  anima (opacidade, transformações, cores, tamanho, posição); nas outras
  (`max-height`, `margin`, `visibility`...) a mudança é imediata e sem evento.
  As animações de `::before` e `::after` ainda não avisam.
- `<iframe>`: na impressão e no PDF saem vazios, e um quadro da mesma origem da
  página não dá acesso ao documento dele.
- Sem extensões e sem sincronização de contas.
- As senhas ficam presas ao usuário do Windows: o cofre não abre em outra conta
  nem depois de reinstalar o sistema. Para levar a outro lugar, exporte o CSV
  (que fica sem proteção). O preenchimento não entra em `iframe`.
- DRM: EME com Clear Key e, no Windows, PlayReady (SL2000/SL3000) pelo
  Media Foundation do sistema — o vídeo protegido não aparece em capturas
  de tela, por desenho. Teste local em [bench/drm](bench/drm).
- **A Netflix ainda não toca.** O login e o catálogo funcionam, mas o player,
  mesmo com conta, só pede Widevine ao Rush, e o Widevine exige licença do
  Google, que o projeto não tem. O PlayReady está pronto do nosso lado, mas
  quem escolhe o sistema é o serviço. Outros serviços comerciais não foram
  testados com conta.
- Sites com verificação anti-robô pesada podem recusar o Rush: o Stack Overflow
  para na verificação do Cloudflare e a busca do Google pode pedir um captcha.

## Contribuindo

Relatos de sites que quebram são muito bem-vindos: abra uma issue com o
endereço, o que aparece no Rush e o que aparece no Chrome ou no Firefox (um
`--shot` de cada ajuda).

Antes de mandar código, rode `cargo fmt --all`, o `clippy` e os testes.

## Licença

O Rush é licenciado sob a **[Mozilla Public License 2.0](LICENSE)**, a
mesma do Firefox e do Servo.

Na prática:

- Você pode usar, estudar, alterar e distribuir o Rush, inclusive em
  produtos comerciais e junto com código de outra licença, até fechado.
- Se distribuir uma versão com **arquivos do Rush alterados**, o código-fonte
  desses arquivos tem de ser publicado sob a MPL-2.0. É assim que as
  melhorias no motor voltam para o projeto.
- Arquivos novos seus, que só usam o Rush, podem ter a licença que você quiser.
- A MPL-2.0 é compatível com a GPL e a LGPL.

Toda contribuição enviada ao Rush é licenciada sob a MPL-2.0, como o resto
do código.

Dados e bibliotecas de terceiros e suas licenças estão em
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
