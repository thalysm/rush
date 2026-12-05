# ADR 0007: Imagens raster por adaptador, SVG pelo motor

- Status: aceito
- Data: 2026-12-05

## Contexto

Sites reais dependem de imagens: fotos de destaque, logotipos, ícones SVG
inline (lucide, heroicons) e fundos com `url()`. Sem elas, páginas como as de
produtos modernos ficam irreconhecíveis.

## Decisão

- **Raster (PNG, JPEG, GIF, WebP)** entra pela porta `ImageDecoder` do
  `rush-engine`, implementada pelo adaptador `rush-image` sobre a crate
  `image` 0.25 (MIT/Apache-2.0, Rust puro), só com os formatos citados.
  Os limites de decodificação (12 000 px de lado, 512 MB de alocação) ficam no
  adaptador, antes de qualquer alocação grande.
- **SVG é do motor** (`rush-svg`, sem dependências externas): caminhos com
  todos os comandos (inclusive arcos), formas básicas, `transform`, `fill` e
  `stroke`, `currentColor`, regras nonzero/evenodd e antisserrilhado por
  cobertura. Serve tanto `<svg>` inline quanto arquivos `.svg` em `<img>` e
  `url()`, rasterizados no dobro do tamanho intrínseco.
- `data:` URIs (base64 ou percent-encoded) são decodificados pelo motor.
- O motor guarda as imagens em `Page::images`, pela mesma chave que o layout
  usa (o `src` cru, ou a URL absoluta das `url()` de CSS, que são tornadas
  absolutas em relação à folha ao carregar).

## Memória e tempo

- Imagens maiores que 1600 px de lado são reduzidas por média de área ao
  carregar; o tamanho intrínseco original é mantido para o layout.
- Teto de 96 imagens e 192 MB por página.
- Só se buscam imagens de elementos visíveis (`display` diferente de `none`).
- Até 8 buscas em paralelo, com prazo de 12 s por sub-recurso (CSS e
  imagens), para um servidor lento não segurar a página.
- Na janela, o documento aparece primeiro; as imagens chegam num segundo
  evento e só então o layout é refeito.

## Consequências

- AVIF e ICO não são suportados por enquanto (AVIF exigiria `dav1d`, em C).
- Filtros, máscaras, gradientes e texto dentro de SVG ainda não são
  desenhados; gradientes usam a cor da primeira parada.
- Trocar o decodificador (por um próprio, por exemplo) não exige mudar o motor.
