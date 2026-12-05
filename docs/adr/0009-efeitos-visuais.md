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

- Raio único por caixa (sem raios por canto); `mix-blend-mode` ignorado.
- `perspective` e 3D real ignorados (achatados).
- `backdrop-filter` não acompanha a transformação/opacidade do próprio elemento.
- Teste de clique (hit-testing) ainda ignora transformações.
