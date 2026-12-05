# ADR 0008: Fontes da web (`@font-face`) com decodificação própria

- Status: aceito
- Data: 2026-12-05

## Contexto

Sites modernos trazem as próprias fontes: o atlastreino.com usa Geist e
Geist Mono (variáveis, WOFF2, via `next/font`); o tikritica.com usa Poppins
(400/500/600/700) e Bricolage Grotesque (variável, eixos `wght` e `opsz`).
Sem elas, o texto sai em Segoe UI, com outras larguras e outras quebras de
linha. O ADR 0002 proíbe dependências externas no núcleo, e o WOFF2 exige
Brotli.

## Decisão

- **Nova crate de núcleo `rush-font`, sem dependências e sem `unsafe`:**
  - `decode` reconhece TTF/OTF, WOFF 1.0 (zlib próprio, RFC 1950/1951) e
    WOFF 2.0 (Brotli próprio, RFC 7932, com o dicionário estático de 122 KB
    e as 121 transformações; reconstrução das transformações de `glyf`/`loca`
    e `hmtx`) e devolve um sfnt simples, com somas de verificação corretas.
    Coleções (`.ttc`) não são aceitas da web.
  - `instance` gera uma instância estática de uma fonte variável TrueType
    (`fvar`, `avar`, deltas do `gvar` com IUP, pontos fantasmas para os
    avanços). Conferido ponto a ponto com o `fontTools.varLib.instancer`.
  - `Kerning` lê o kerning de pares do recurso `kern` do `GPOS` (PairPos
    formatos 1 e 2, inclusive via Extension) e, sem ele, a tabela `kern`.
  - `face` tem os descritores de `@font-face` e as regras de escolha do CSS
    Fonts 4 (estilo; peso: 400–500 procura até 500, depois mais leve, depois
    mais pesado; abaixo de 400 mais leve primeiro; acima de 500 mais pesado
    primeiro; `unicode-range`), usadas pelo motor e pelo adaptador de texto.
- **`rush-css`** lê `@font-face` estruturado: `font-family`, `src` (`url()`
  com `format()`, `local()`), `font-weight` (inclusive faixas), `font-style`,
  `unicode-range`, `font-display`, `size-adjust` e `ascent-/descent-/line-gap-override`,
  respeitando o `@media` em volta.
- **`rush-engine`** decide o que baixar (`Page::font_requests`):
  - só faces de famílias citadas por elementos visíveis com texto, no peso e
    estilo que o CSS escolheria para cada combinação usada;
  - só fatias de `unicode-range` com algum caractere da página (a latina
    primeiro);
  - o melhor formato oferecido (WOFF2 > WOFF > TTF/OTF; EOT e SVG nunca);
    sem URL suportada, a lista de `local()`;
  - teto de 32 faces e 48 MB decodificados por página; até 8 buscas em
    paralelo; a decodificação roda na thread de busca.
- **`rush-text`** registra as fontes (`register_web_font`,
  `register_local_font`) e casa `FontSpec` com faces: a lista `font-family`
  em ordem (web primeiro, depois a família do sistema de mesmo nome, por nomes
  de arquivo conhecidos, sem varrer pastas), depois a fonte padrão e fontes de
  símbolos. Genéricas, como no Chrome do Windows: `sans-serif` → Arial,
  `system-ui`/`ui-sans-serif` → Segoe UI (cada uma com id próprio em
  `rush_gfx::family`), `serif` → Times New Roman, `monospace` → Consolas (com
  candidatos de macOS e Linux); a fonte padrão do fim da cadeia é Segoe UI. Segoe UI
  usa os arquivos reais de cada peso (Light, Semilight, Semibold, Bold, Black).
  Sem a face do peso/estilo, há negrito e itálico sintéticos (curva do Skia).
- **Na janela**, a página é montada numa thread; as fontes são buscadas logo
  depois do documento e do CSS e seguram o primeiro desenho por até 2,5 s
  (como o bloqueio de texto do navegador). As que chegam depois entram por um
  evento próprio, que registra a fonte e refaz o layout; `font-display:
  optional` atrasada é descartada. Os bytes atravessam threads; o registro de
  fontes vive só na thread da interface.
- **No modo `--shot`**, fontes e imagens são buscadas em paralelo e todas as
  fontes entram antes do layout; o relatório mostra quantidade, bytes e tempos.

## Memória

- Uma cópia lida por arquivo ou instância. Fontes estáticas da web soltam os
  bytes sfnt logo depois de lidas; as variáveis os guardam para gerar
  instâncias (no máximo 8 por fonte: pesos × tamanhos ópticos quantizados).
- Cada fonte da web tem donos (aba + navegação). Quando nenhuma aba viva usa
  mais uma fonte, ela é descartada, com as instâncias e os caches.
- `Fonts::set_scope(dono)` restringe a escolha de faces às fontes da web do
  documento em uso (a janela chama antes do layout e do desenho de cada aba;
  o `--shot`, de página única, enxerga todas). A chave da cadeia inclui o
  escopo, então páginas diferentes com famílias de mesmo nome não se misturam.
- Caches de avanço (16 384), de cadeias (512), de palavras moldadas (2 ×
  4 096) e de glifos rasterizados (4 096) são limitados.
- `RUSH_NO_WEBFONTS=1` desliga as fontes da web (para comparar).

## Moldagem

Decidido depois (mesmo dia), para chegar perto do Chrome no texto latino.

- **`rush_font::Gsub`** lê `GSUB` e `GDEF` direto dos bytes (só uma cópia
  das duas tabelas por fonte, compartilhada entre instâncias). Lookups 1
  (simples), 2 (múltipla), 3 (alternativa: a primeira, ou a de número `n`
  em `"salt" n`), 4 (ligadura), 5 e 6 (contextual e encadeada, formatos 1–3,
  com lookups aninhadas) e 7 (extensão), respeitando as `LookupFlag`
  (ignorar bases/ligaduras/marcas, classe de anexação, conjuntos de marcas).
  Como no HarfBuzz para scripts simples, as lookups de todos os recursos
  pedidos são aplicadas em ordem de índice. Script do trecho pelo primeiro
  caractere com script (`latn`, `cyrl`, `grek`...; senão `DFLT`); língua
  padrão do script (o `locl` só muda algo se a fonte o põe no `LangSys`
  padrão). Limites contra fontes hostis: aninhamento 8, buffer até 4× o
  texto, orçamento de operações por palavra.
- **Recursos padrão** (os do Chrome para texto latino): `ccmp`, `locl`,
  `rlig`, `rclt` sempre; `liga`, `clig`, `calt` e `kern` ligados e
  desligáveis. Com `letter-spacing` ≠ 0, `liga`/`clig`/`dlig`/`hlig` saem
  (CSS Text 3). O kerning continua o de pares do `GPOS`/`kern`.
- **Pipeline em `rush-text`**: o texto é cortado em palavras e espaços
  (cada espaço sozinho, como o cache de palavras do Blink; não há kerning
  através de espaços). Cada palavra: caracteres → face e glifo pela cadeia
  (por caractere, com fallback) → trechos de mesma face → `GSUB` → avanços
  (`hmtx` do glifo final) + kerning. `letter-spacing` entra depois, por
  caractere (um glifo de ligadura soma o de todos os seus caracteres), fora
  do cache. Medida (`advance`) e desenho (`for_each_glyph`) usam a mesma
  palavra moldada, então as larguras do layout batem com o desenho.
- **Cache de palavras**: mapa por hash FxHash de (cadeia, tamanho em ¼ px,
  recursos, texto), conferido pelo texto; duas gerações de 4 096 palavras (a
  atual cheia vira a antiga; um acerto na antiga volta). Invalidado junto com
  as cadeias (registro de fonte nova, troca de donos).
- **`fontdue`** passa a carregar também os glifos alcançáveis pelo `GSUB`
  (`load_substitutions`), senão ligaduras e `tnum` não teriam avanço nem
  contorno.

### Abertura das fontes do sistema

O `fontdue` lê os contornos de todos os glifos do `cmap` ao abrir uma fonte:
35 ms na Segoe UI, 32 ms na Times itálica, 75 ms na Segoe UI Symbol, e isso
dominava o primeiro layout (no atlastreino.com, ~150 de ~160 ms).

- **Subconjunto**: `rush_font::subset` remonta a fonte só com os contornos
  pedidos (e os componentes dos compostos); os outros glifos ficam vazios
  mas mantêm id e avanço, e `cmap`, `hmtx`, `GSUB` e kerning são os da fonte
  inteira. Tabelas que o rasterizador não usa (dicas, `GPOS`, `post`, cores,
  `DSIG`) saem. Uma fonte do sistema abre com latim, pontuação, moedas e o
  bloco do caractere que a pediu: 3–7 ms. Cada caractere resolvido marca os
  glifos do seu bloco de 128; glifos do `GSUB` também; no primeiro desenho
  que precisa de um glifo sem contorno, o arquivo é relido e o subconjunto
  refeito com tudo o que foi pedido (o id da face não muda). Também economiza
  memória: só os contornos usados ficam no processo. Fontes sem `glyf` (CFF)
  e coleções são lidas inteiras.
- **Fallback pelo `cmap`**: antes de abrir uma candidata do sistema para um
  caractere que a página não cobre, `rush-text` lê só o diretório e o `cmap`
  do arquivo (`CharMap`, formatos 4 e 12) e pula as que não têm o
  caractere. Caracteres de apresentação emoji vão para a Segoe UI Emoji
  antes da Segoe UI Symbol, como no Chrome.
- Resultado no atlastreino.com (primeiro layout, mesmo binário com e sem):
  157 → 44 ms (`RUSH_LAYOUT_STATS`), total do `--shot` 165 → 67 ms.

### Representação em `FontSpec`

`FontSpec` continua `Copy`; ganhou `features: FontFeatures` (12 bytes):

- `mask: u32` — um bit por recurso conhecido (`rush_gfx::feature`: `liga`,
  `clig`, `calt`, `dlig`, `hlig`, `kern`, `tnum`, `pnum`, `lnum`, `onum`,
  `zero`, `frac`, `afrc`, `ordn`, `sups`, `subs`, `smcp`, `c2sc`, `case`,
  `salt`, `swsh`, `cpsp`, `ss01`–`ss08`, `cv01`, `cv02`), já com padrões e
  propriedades aplicados;
- `extra: u16` — id na tabela global `rush_gfx::font_settings` de uma lista
  `(tag, valor)` com o que não cabe nos bits (tags desconhecidas, valores
  > 1). A tabela é única para o processo (`Mutex`), sem repetição, com teto
  de 4 096 listas (cheia, o resto é ignorado); ids são estáveis, então a
  chave de cache continua um número;
- `variations: u16` — `font-variation-settings`, na mesma tabela;
- `flags: u8` — `font-optical-sizing: none` e `font-synthesis` sem
  `weight`/`style`.

Em `rush-style`, `ComputedStyle::font_variants` guarda cada propriedade
separada (todas herdadas): `font-variant-ligatures`, `-numeric`, `-caps` (e o
atalho `font-variant`), `font-kerning`, `font-feature-settings`,
`font-variation-settings`, `font-optical-sizing`, `font-synthesis(-weight,
-style)`. `font()` combina na ordem do CSS Fonts 4 §7.2: padrões →
`font-kerning`/`font-variant-*` → `font-feature-settings`.

### Variações e síntese

- Instâncias de fontes variáveis agora usam todos os eixos do `fvar`:
  `wght` do peso, `opsz` do tamanho (salvo `font-optical-sizing: none`) e os
  eixos de `font-variation-settings`, que têm a palavra final (como no CSS);
  eixos que a fonte não tem são ignorados. O instanciador já aceitava eixos
  quaisquer. Chave de instância: (wght, opsz, id das variações), até 8.
- Negrito sintético só quando a faixa de pesos da face não chega a 600 e a
  face real é mais leve, e nunca com `font-synthesis` sem `weight`; itálico
  sintético idem com `style`.

### Gama e contraste do texto

O Chrome no Windows (Skia, `SkMaskGamma`, com os parâmetros do DirectWrite:
gama 1,8 e contraste 1,0) corrige a cobertura dos glifos conforme a
luminância da cor do texto: texto claro engorda (`cobertura^(1/1,8)` no caso
do branco), texto escuro ganha contraste. `rush-paint` faz o mesmo em
`draw_glyph` com uma tabela de 8 níveis de luminância × 256 (2 KB, calculada
uma vez); o alfa da cor não entra, como no Skia. Calibrado contra capturas
do Chrome: no parágrafo cinza-claro do atlastreino.com a tinta total (soma
da cobertura) ficava 26% abaixo da do Chrome, e 12% depois (o fundo da
captura ainda difere: cinza 28 contra 13, o que puxa a medida para baixo);
na nota pequena, de 32% para 19%. Gama 1,7 ficaria um pouco mais perto
nesse texto, mas 1,8 é o padrão do DirectWrite.

## Consequências

- Sem `GPOS` além do kerning de pares: marcas (acentos combinados) não são
  posicionadas por âncoras, e não há deltas de kerning de fontes variáveis.
- Sem lookup 8 (encadeada reversa) nem `FeatureVariations` (substituições
  que dependem dos eixos, como o `$` de pesos altos); sem moldagem complexa
  (árabe, índicas) nem bidi.
- Kerning e ligaduras não atravessam espaços nem trocas de face.
- `font-variant-position`, `font-variant-east-asian`,
  `font-variant-alternates` e `font-language-override` não são lidos; `locl`
  usa só a língua padrão.
- Eixo `ital`/`slnt` não é escolhido por `font-style` (só por
  `font-variation-settings`); itálico sem face continua sintético.
- Fontes CFF (`.otf` com contornos PostScript) passam pelo decodificador, mas
  só são desenhadas se o rasterizador do adaptador (hoje `fontdue`) as ler;
  variáveis CFF2 não são instanciadas.
- Fontes do sistema não são aquecidas em outra thread: a primeira abertura
  de cada uma custa 3–7 ms no layout (a de emoji lê os 12 MB do arquivo), e
  reabrir o subconjunto custa o mesmo no primeiro desenho que precisar.
- O escopo de fontes depende de quem desenha chamar `set_scope`; sem ele
  (`None`), todas as fontes registradas valem, como antes.
