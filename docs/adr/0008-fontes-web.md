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
  símbolos. Genéricas: `sans-serif`/`system-ui` → Segoe UI, `serif` → Times
  New Roman, `monospace` → Consolas (com candidatos de macOS e Linux). Segoe UI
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
- Caches de avanço (16 384), de cadeias (512) e de glifos rasterizados
  (4 096) são por face real e limitados.
- `RUSH_NO_WEBFONTS=1` desliga as fontes da web (para comparar).

## Consequências

- Sem modelagem de texto: ligaduras, `font-feature-settings`,
  `font-variant-*` e contextuais do `GSUB` não são aplicados; o kerning é só
  de pares e sem deltas de fontes variáveis.
- Eixos variáveis além de `wght` e `opsz` (por exemplo `slnt`, `wdth`) e
  `font-variation-settings` ficam no padrão da fonte.
- Fontes CFF (`.otf` com contornos PostScript) passam pelo decodificador, mas
  só são desenhadas se o rasterizador do adaptador (hoje `fontdue`) as ler;
  variáveis CFF2 não são instanciadas.
- Fontes de uma página valem para todas as abas enquanto ela estiver aberta
  (o registro é um só); famílias de mesmo nome em sites diferentes se somam.
