# ADR 0009: Efeitos visuais (sombras, filtros, transformações) por camadas na CPU

- Status: aceito
- Data: 2026-12-05

## Contexto

Os sites de referência (atlastreino.com, tikritica.com) usam Tailwind: `box-shadow`
montado com `var(--tw-shadow)` e placeholders `0 0 #0000`, `backdrop-filter: blur()`
em cabeçalhos e cartões, `filter`, `opacity` de grupo e `transform`/`rotate`/`scale`.
Sem isso a página fica "chapada" em relação ao Chrome. Tudo precisa caber na
rasterização por CPU (ADR 0006) e nos crates do núcleo, sem dependências (ADR 0002).

## Decisão

1. **Estilo** (`rush-style`): `box-shadow`, `text-shadow`, `filter`, `backdrop-filter`,
   `transform`, `transform-origin`, `translate`, `scale`, `rotate` viram valores
   computados (`Shadow`, `Filter`, `TransformFn`). Sombras transparentes e funções
   neutras são descartadas no parse: os placeholders do Tailwind não custam nada.
   Funções 3D são aceitas e achatadas em 2D. `--x: initial` (camada `properties` do
   Tailwind v4) conta como variável não definida, e o `var()` usa o fallback.
2. **Display list** (`rush-gfx`): itens novos `BoxShadow`, `PushLayer(Box<Layer>)` e
   `PopLayer`. `Layer` leva limites, opacidade, matriz afim (absoluta, em px CSS do
   documento), filtros, `backdrop-filter` e um recorte opcional do pai.
3. **Layout** (`rush-layout`): mantém as caixas sem transformação. Translação pura só
   desloca os itens (caminho rápido, sem camada). Rotação/escala/inclinação, filtros e
   `opacity < 1` abrem uma camada; camadas de opacidade com um só item são dobradas no
   alfa do item. Transformação e filtro criam contexto de empilhamento e passam a
   conter descendentes `fixed`.
4. **Pintura** (`rush-paint`): a camada é rasterizada num buffer pré-multiplicado do
   tamanho dos seus limites recortados pela área visível (mais a margem do desfoque),
   filtrada e composta com amostragem bilinear pela matriz inversa. Camadas só com
   translação ficam alinhadas à grade (cópia 1:1). Filtros de cor consecutivos viram
   uma só matriz 4×5.
5. **Desfoque**: três passadas de caixa separáveis (aproximação de gaussiana com
   σ = blur/2), com somas de prefixo e redução de resolução (2/4/8×) quando σ é grande.
6. **`box-shadow`**: máscara desfocada do retângulo arredondado em "nine-patch" (as
   linhas e colunas do miolo são guardadas uma vez), em cache por thread de até 4 MiB.
   A externa só pinta fora da border box (o miolo é pulado); a interna só dentro da
   padding box. A externa vai abaixo do fundo; a interna, acima do fundo e abaixo da
   borda.
7. **Raios por canto** (`rush_gfx::Radii`): oito números (horizontal e vertical de
   cada canto, na ordem topo-esquerda, topo-direita, base-direita, base-esquerda).
   O estilo guarda os quatro cantos como `(Len, Len)` (longhands, forma de 4 valores e
   `/` elíptico; `%` horizontal da largura, vertical da altura) e `radii(w, h)` aplica a
   regra de sobreposição do CSS (todos os raios encolhem na mesma proporção). Fundos,
   degradês, imagens, sombras, bordas, `backdrop-filter` e o recorte de `overflow`
   usam os mesmos raios. Raios iguais caem no caminho antigo de raio único
   (resultado idêntico, mesma velocidade); `RoundBorder` é a borda arredondada de
   largura e cor únicas, e `Border` ganhou `radii` para lados diferentes (a troca de
   cor nos cantos é na diagonal). A curva interna (padding box, content box de
   imagens) é a externa recuada pelas larguras de borda/padding.
8. **Recorte arredondado de `overflow`**: com `overflow` nos dois eixos e raio, o
   conteúdo vai numa camada com `round_clip` (retângulo e raios no espaço do pai),
   aplicado como cobertura na composição. Em `finish` a camada é desfeita quando
   nenhum item alcança a área dos cantos (vira o recorte retangular de sempre), então
   cartões cujo conteúdo fica no miolo não pagam buffer.
9. **Modos de mistura**: `mix-blend-mode` abre uma camada com `Layer::blend` e cria
   contexto de empilhamento; a composição usa a fórmula da especificação
   (co = cs·(1−αb) + cb·(1−αs) + αs·αb·B(Cb, Cs)) contra o que já está no buffer do
   pai. Todos os modos separáveis e os não separáveis (hue, saturation, color,
   luminosity). `isolation: isolate` abre um grupo próprio, desfeito em `finish` se
   nenhum filho mistura; outros contextos de empilhamento sem camada não isolam (a
   mistura enxerga o que está abaixo deles).
10. **Fundos em ladrilhos**: `background-size` (`cover`, `contain`, um ou dois
   comprimentos/porcentagens), `background-position` (1 a 4 valores, com deslocamento
   a partir das bordas) e `background-repeat` (`space`/`round` repetem como `repeat`)
   valem para imagens e degradês; a primeira camada da lista vale para todas. Cada
   ladrilho é um item; `DisplayItem::Gradient` ganhou `clip` (como `Image`): `rect` é
   a geometria do degradê (o ladrilho) e `clip` a parte visível, com os cantos
   `radii` da caixa. No máximo 4096 ladrilhos por camada. Paradas de degradê em px
   (`white 1px, transparent 1px`, as linhas de grade do Tailwind) viram frações do
   comprimento da linha do degradê no layout.
11. **Máscaras** (`mask-*` e `-webkit-mask-*`: `image`, `size`, `position`, `repeat`,
   `composite` com as palavras do padrão e as antigas do WebKit, `mode` e o atalho
   `mask`): o elemento abre uma camada (cria contexto de empilhamento) com
   `Layer::mask`, resolvida no layout contra a border box (ladrilhos como no fundo;
   imagens ainda não carregadas ficam de fora). Na pintura, depois dos filtros, cada
   camada da máscara é pintada pelo próprio rasterizador no espaço do buffer da camada
   (por isso acompanha a transformação), combinada com as de baixo por
   `mask-composite` (add, subtract, intersect, exclude) e multiplica o alfa do
   conteúdo. Camadas vivas guardam o resultado já mascarado no cache.
12. **Ordem de pintura pela árvore**: a chave de empilhamento usa a posição do nó em
   pré-ordem, não o id. Nós criados por script (React cria os filhos antes de
   anexá-los) têm ids menores que os pais, e o fundo da caixa saía por cima do
   conteúdo dela (o cartão "Seu universo de críticas" do tikritica.com com JS).

## Limites de custo

- Buffer de camada: no máximo 12 Mi pixels (≈ 48 MiB); acima disso camadas
  transformadas são rasterizadas em escala menor. Na prática: 0,1 MiB no tikritica e
  4,4 MiB no atlastreino (uma camada do tamanho da viewport).
- `RUSH_PAINT_STATS=1` imprime no stderr itens, camadas, maior buffer e tempo de
  pintura de cada display list.
- Medido em 1280 px de largura (página inteira no `--shot`): tikritica 93 → 42 ms,
  atlastreino 158 → 123 ms. Os degradês (tabela de cores pré-multiplicada) e as imagens
  (bilinear em ponto fixo) ficaram mais baratos e pagam o custo dos efeitos.

## Lacunas conhecidas

- `background-blend-mode` é lido mas ainda não pinta (as camadas de fundo se compõem
  normalmente).
- `background-size`/`-position`/`-repeat` têm um valor só para todas as camadas;
  `background-origin`/`-clip` (inclusive `background-clip: text`) não existem: os
  ladrilhos partem da border box.
- Máscara só em caixas de bloco (não em elementos inline); `mask-clip`/`-origin`
  fixos na border box; `mask-border` ignorado.
- Recorte arredondado só com `overflow` recortando nos dois eixos.
- `perspective` e 3D real ignorados (achatados).
- `backdrop-filter` não acompanha a transformação/opacidade do próprio elemento.
- As áreas clicáveis seguem a transformação pela caixa envolvente (não pelo
  quadrilátero exato).
