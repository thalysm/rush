# ADR 0010: Animações, transições, `:hover` e rolagem suave com pintura incremental

- Status: aceito
- Data: 2026-12-05

## Contexto

Os sites de referência animam pouco, mas o pouco aparece: `animate-pulse`/`ping`/`spin`
do Tailwind, o Ken Burns da capa do tikritica.com (`transform` de 14 s, só com
`prefers-reduced-motion: no-preference`) e, principalmente, `transition` + `:hover` em
botões, links e cartões. A rolagem do Chrome é suave na roda e no teclado. Tudo isso
precisa caber na rasterização por CPU (ADR 0006) com CPU zero quando nada se move, e um
layout do atlastreino.com custa ~100 ms (frio: 200–500 ms): não dá para refazer layout
por quadro.

## Decisão

1. **CSS** (`rush-css`): `@keyframes` (e os prefixos `-webkit-`/`-moz-`/`-o-`) entram na
   `Stylesheet` com camada de cascata e media query; seletores `0%`/`from`/`to`, várias
   porcentagens por quadro, `!important` descartado. `:hover`, `:is()`/`:where()`/
   `:not()` com seletores complexos (Tailwind v4 `group-hover` vira
   `:is(:where(.group):hover *)`). `prefers-reduced-motion` segue uma preferência
   global (desligada por padrão; `RUSH_REDUCED_MOTION=1` liga).
2. **Estilo** (`rush-style::anim`): `animation-*` e `transition-*` computados (com os
   atalhos), funções de tempo `cubic-bezier` (Newton + bisseção), `steps()` (todas as
   posições) e `linear()`, e a amostragem dos valores: `opacity`, `transform`
   (`translate`/`scale`/`rotate` também), `filter`, cores (`color`, fundo, borda; em
   sRGB pré-multiplicado), `box-shadow`, `width`/`height`/`top`/`right`/`bottom`/`left`.
   Transformações de mesma forma interpolam por função; formas diferentes, pela matriz
   decomposta (CSS Transforms "unmatrix"). Transições seguem a regra de reversão
   encurtada da especificação. `:hover` é um conjunto de elementos dado pela janela;
   `hover_sensitive` diz quais elementos casam algum composto com `:hover`.
3. **Documento vivo** (`rush-engine::Live`): guarda os estilos-base, o layout corrente,
   as animações (linha do tempo do documento em ms) e as transições por elemento.
   Antes do layout os estilos ganham **marcas explícitas** (campos que nunca vêm da
   cascata):
   - `will_animate`: opacidade/transformação/filtro animados. O layout abre uma
     camada do elemento com `Layer::owner` (id + 1), achada pelo dono e nunca desfeita;
     cada quadro troca opacidade, matriz e filtros desse `PushLayer` (sem layout). A
     camada também sai com `live`: o `rush-paint` guarda o bitmap do conteúdo (num
     degrau de escala de 2^(1/4)) e cada quadro só o compõe (translação: cópia com
     deslocamento inteiro; o resto: bilinear). Os itens acima de uma camada viva são
     guardados em grupos (bitmaps) até a próxima camada que lê o fundo. Uma camada só
     de prontidão (um `:hover` que ainda não aconteceu) não muda a ordem de pintura:
     não vira contexto de empilhamento e, com um posicionado antes dela, fica no fluxo
     (`anim_waits`);
   - `paint_tag`/`tag_node`: os itens do elemento (`TAG_BOX`: fundo e borda;
     `TAG_TEXT`: texto dele e dos descendentes que herdam a cor; `TAG_BG`: ladrilhos de
     fundo) vão para `LayoutTree::tags` com o dono; cada quadro troca a cor desses
     itens ou desloca os ladrilhos (`background-position`, ex. o `shimmer`: o layout
     emite um ladrilho a mais antes de cada eixo repetido, e o deslocamento é tomado
     módulo o ladrilho). Elementos com `:hover` e com transição de cor já nascem
     marcados;
   - `ComputedStyle::anchor`: o layout registra a border box do elemento (origem das
     transformações, porcentagens de `translate`, e quem está sob o ponteiro).
     Elementos inline registram um retângulo por fragmento de linha (`:hover` em `<a>`
     dentro de texto funciona; links aninhados continuam com o `href` de dentro).
   Propriedades que mexem em caixas (`width`, `top`...) e `box-shadow` refazem estilo e
   layout (caminho lento), no máximo uma vez a cada 2× o custo do layout. Faixas
   terminadas são assadas no estilo no próximo layout.
   **Restilo incremental**: a cascata guarda, por elemento, o estilo e as variáveis
   (`StyleMemo`); `:hover` só recalcula os elementos atingidos. `HoverIndex` lê as
   regras com `:hover` e diz, para os elementos que entraram ou saíram do hover, quem
   pode mudar: o próprio elemento, a subárvore (`.a:hover .b`) ou os irmãos
   (`.a:hover ~ .b`), filtrando pela parte estática do seletor; os filhos de quem
   mudou herdam por cópia barata. `Live::invalidate_attr`/`invalidate_subtree`
   (mudanças do DOM vindas do JS) usam o mesmo caminho; folhas de estilo novas
   (`invalidate_style_sheets`) refazem tudo.
4. **Quadros**: `Live::frame(t, área visível)` devolve só as áreas mudadas
   (documento e `fixed`); `Live::next_frame` diz quando o próximo quadro é necessário,
   ignorando elementos fora da tela (com margem de 64 px), sem caixa, ou com animações de
   propriedades que não sabemos animar. Mudança menor que meio nível de alfa e 1/3 px
   nos cantos não repinta. A janela usa `ControlFlow::WaitUntil` só enquanto há
   animação visível ou rolagem em curso (`rush-core::FrameClock`: ritmo da tela até
   60 Hz, e quadros caros espaçam os seguintes para no máximo ~50% de CPU), e
   `ControlFlow::Wait` no resto. Janela coberta ou minimizada: nenhum quadro.
5. **Pintura incremental** (`apps/rush/src/raster.rs`): o conteúdo que rola fica num
   raster persistente do tamanho do cartão em px físicos, alinhado a px inteiros. Na
   rolagem as linhas são deslocadas e só a faixa nova é pintada; em animações e
   `:hover` só os retângulos danificados. Os `fixed` são compostos por cima a cada
   quadro (dependem do que está embaixo: `backdrop-filter`). A janela mantém o próprio
   quadro e só a parte mudada vai para o `softbuffer` (`present_with_damage`, com cópia
   parcial quando `buffer.age() == 1`). Mudanças só da interface (abas, barra de
   endereço) recompõem a janela sem repintar a página.
6. **Rolagem suave** (`rush-core::SmoothScroll`): roda com "dentes" (100 px, como o
   Chrome) e teclado (setas, PageUp/PageDown/Espaço, Home/End) animam com
   desaceleração cúbica (160/220 ms), acumulando no alvo; trackpad (pixels) vai direto.
   Com `prefers-reduced-motion`, tudo vai direto. A rolagem suave pedida pela página
   (`behavior: 'smooth'`, `scroll-behavior`) é outra: anda um passo por quadro no relógio
   do JavaScript (`rush-webapi::motion`), para se a pessoa rolar no meio e avisa com
   `scrollend`. Os pontos de `scroll-snap` são os mesmos para a roda e para o JavaScript
   (`rush-layout::snap`).

## Medidas (release, 1280×900, escala 1)

`rush --bench-anim <url> [ms] [largura] [altura]` roda as animações com o relógio de
quadros da janela e confere o raster incremental contra uma pintura nova.

- Ken Burns do tikritica.com (0–3 s): **59 quadros/s, ~20% de CPU** (quadros pintados
  ~6 ms: camada viva 3,4 ms, grupos 1,2 ms, camadas que leem o fundo 1,1 ms); antes
  9,7 quadros/s e 51%. Depois da troca de slide, 15% de CPU; parada, 3–4%.
- `:hover` no atlastreino.com: 30,5 → 2,0 ms por troca (estilo 29,4 → 1,1 ms), com
  estilos idênticos aos da cascata completa.
- 25 skeletons com `shimmer` e uma grade de 54 px andando (página de teste): 60
  quadros/s, ~28% de CPU, sem layout. As áreas danificadas vizinhas são unidas antes
  de pintar (cada pintura percorre a lista inteira): sem isso eram 25 ms por quadro.

- `rush --bench-scroll https://atlastreino.com`: rolar a página inteira (8709 px) com a
  roda a 60 Hz custa **0,8 ms por quadro em média** (p95 1,4 ms, máx 5 ms), 3,5% do
  cartão pintado por quadro, contra 55 ms de uma pintura completa. O raster incremental
  é igual pixel a pixel a uma pintura do zero.
- Janela parada no atlastreino.com: **0 s de CPU em 10 s**; 25 dentes de roda seguidos:
  ~11% de um núcleo. A animação `pulse` fica fora da tela no topo e não pede quadros.
- tikritica.com: o Ken Burns repinta a capa inteira (camada de imagem transformada +
  degradês: ~55 ms por quadro na CPU); com o limite de custo roda a ~10 quadros/s e
  ~50% de um núcleo durante os 14 s, depois CPU zero.

## Consequências

- `rush --shot <url> <png> --at-ms N` mostra a página N ms depois do carregamento.
- O layout registra caixas pedidas (`anchor`) como links internos, inclusive por
  fragmento de linha em elementos inline.
- `:hover` só restila os elementos atingidos; o layout só é refeito se a mudança não
  couber nos remendos (no atlastreino.com ainda 19 de 64 trocas mudam caixas).
- `background-size` e propriedades não listadas acima não animam.
- O cache de bitmaps custa memória (até 64 MiB por thread); camadas vivas maiores que
  4 Mi pixels e grupos maiores que 6 Mi pixels caem na pintura de sempre. Com 16 MiB a
  troca de slide do tikritica.com (duas camadas de ~4,5 MiB num degrau acima da tela,
  mais os grupos) expulsava as entradas a cada quadro.
- Camada viva com filtro animado (`blur()` que diminui numa troca de slide): o conteúdo
  sem filtro fica num bitmap próprio (folga de 16 px CSS por degrau acima da margem do
  filtro) e só o filtro é refeito por quadro. Camada parada com máscara, filtro ou
  muitos itens (a grade com `mask-image` sob o brilho do atlastreino.com) também guarda
  o bitmap final: repintar o que anima por cima dela não a rasteriza de novo.
- Elemento cuja opacidade/transformação o JS muda a cada quadro (framer-motion) ganha
  camada na segunda mudança (um layout por elemento, no máximo 512).
- Invalidação de estilo por conjuntos (`rush_style::Invalidation`, como o
  `RuleFeatureSet` do Blink): classe, id e atributo que só aparecem no sujeito dos
  seletores recalculam só o nó; os que aparecem à esquerda de um combinador de
  descendente/irmão alcançam a subárvore ou os irmãos seguintes; `:has()` no sujeito
  invalida ancestrais e irmãos anteriores, e fora do sujeito só refaz tudo quando a
  lista de filhos de quem casa o composto muda. O diário do `rush_dom::Document`
  registra, por atributo, os tokens de classe que mudaram.

## Adendo (dezembro de 2026): rolar com um script no meio

O JS, o layout e a pintura dividem uma thread. Numa página como a galeria da Netflix
(6.491 nós, ~680 capas) um script de 4 s segurava a rolagem por 4 s. Três mudanças:

- **Respiro** (`rush_js::breathe`, `renderer/breathe.rs`): quando chega uma rolagem, a
  thread que lê o canal pede a vez, e o interpretador, no próximo ponto seguro (os mesmos
  do coletor), chama o renderer, que rola e pinta com o layout que já existe. Enquanto o
  script roda, a página (`Page` e `PageJs`) fica fora do `Renderer`. Cliques, teclas e
  ponteiro esperam, na ordem. Não vale com vídeo na página, quadro à vista, ferramentas
  de desenvolvedor abertas ou caixa com rolagem própria sob o mouse; funções nativas
  longas (um layout síncrono, um `JSON.parse` grande) também não param no meio.
- **Repintura do que mudou** (`rush_engine::repaint`): depois de um layout, a lista de
  desenho antiga e a nova são comparadas camada por camada, e só a diferença é pintada.
  Uma fonte nova repinta tudo: o item é o mesmo e o glifo, não.
  `RUSH_CHECK_REPAINT=1` confere cada quadro parcial com uma pintura do zero.
- **Imagens perto da tela não saem do cache** (`ImageStore::plan_restore`): com mais
  imagens do que cabem em 48 MiB, as visíveis eram trocadas pelas de longe e pedidas de
  novo, sem fim, com um layout por volta. Agora as mais perto da vista têm lugar
  garantido, e as que não cabem ficam só comprimidas.

Quadros por segundo rolando a galeria (1280×820, a mesma máquina, uma medição de cada):
antes 10 a 87; depois 17 a 240. Os valores baixos, de 17 a 19, são os segundos em que
chegam levas de capas: ali a rolagem ainda engasga.

## Adendo (dezembro de 2026): o evento `wheel`, para o lado e `Ctrl`+roda

A página agora ouve a roda, e só quem pode cancelar a segura (`renderer/wheel.rs`):

- **Sem ouvinte, ou só passivos** (os de `window`, `document` e `<body>` são passivos se
  a página não disser o contrário, como no Chrome): a página rola na hora, inclusive com
  um script no meio. Quem ouve recebe os passos depois do quadro, somados e com
  `cancelable: false`. O elemento sob o ponteiro é procurado uma vez por gesto, e os
  passos seguintes vão para ele: procurá-lo a cada entrega custava de 1 a 8 ms na página
  de 1600 cartões; assim a entrega custa 0,14 ms, no máximo a cada 150 ms.
- **Ouvinte não passivo no caminho do ponteiro**: é perguntado no primeiro passo. Se não
  cancelar, o resto do gesto (até 500 ms sem passos ou o ponteiro andar 10 px) segue sem
  esperar por ele; se cancelar, cada passo pergunta de novo.
- **Script ocupado ou ouvinte lento**: quem pode cancelar tem 400 ms (o prazo do Firefox).
  Depois disso a página rola, e o evento chega sem poder ser cancelado. O `Ctrl`+roda é a
  exceção: espera a resposta, porque o zoom muda o layout.
- **`Ctrl`+roda e botões laterais** são da janela: o renderer responde
  `ToBrowser::Unhandled`, e o navegador só atende ao que a pessoa acabou de fazer naquela
  aba (o zoom, até a soma dos passos mandados). Botão lateral sem resposta em 500 ms anda
  no histórico assim mesmo.

A página rola para o lado quando algo dela passa da janela (`LayoutTree::scroll_width`: o
`<body>` e o que foi pintado; uma caixa vazia não conta). O histórico guarda só a altura:
voltar a uma página rolada para o lado a mostra do começo da linha.
