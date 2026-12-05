# ADR 0002: Dependências externas só nas bordas, atrás de portas

- Status: aceito
- Data: 2026-12-05

## Decisão

O núcleo (`rush-gfx`, `rush-dom`, `rush-html`, `rush-css`, `rush-style`, `rush-layout`,
`rush-svg`, `rush-font`, `rush-paint`, `rush-engine`, `rush-core`, `rush-js`) **não tem dependências externas**. O que fala com
o sistema operacional entra por adaptadores que implementam portas definidas no núcleo:

| Porta (núcleo) | Adaptador | Biblioteca | Licença | Por quê |
|---|---|---|---|---|
| `ResourceLoader` | `rush-net` | `ureq` 3.5 (recursos `gzip`, `brotli`) | MIT/Apache-2.0 | HTTP/1.1 síncrono, pequeno, sem runtime async; conexões vivas e descompressão gzip e br em Rust puro. HTTP/2 ficou de fora (ver ADR 0012) |
| (deflate) | `rush-net` | `flate2` 1.1 (backend `miniz_oxide`) | MIT/Apache-2.0 | `Content-Encoding: deflate`, que o `ureq` não decodifica. Já vinha com o recurso `gzip` do `ureq`: não aumenta o binário nem a árvore |
| (TLS) | `rush-net` | `native-tls` via ureq | MIT/Apache-2.0 | TLS e certificados do próprio SO. Não compila C no Windows/macOS e não embute uma segunda pilha TLS |
| (URL) | `rush-net` | `url` 2.5 | MIT/Apache-2.0 | implementação do padrão WHATWG URL |
| `TextMeasurer`, `GlyphSource` | `rush-text` | `fontdue` 0.9 | MIT/Apache-2.0/Zlib | rasterizador TrueType em Rust puro, sem C |
| `ImageDecoder` | `rush-image` | `image` 0.25 (png, jpeg, gif, webp) | MIT/Apache-2.0 | decodificadores em Rust puro, sem C (ver ADR 0007) |
| janela/eventos | `apps/rush` | `winit` 0.30 | Apache-2.0 | janelas e entrada multiplataforma |
| apresentação | `apps/rush` | `softbuffer` 0.4 | MIT/Apache-2.0 | entrega um buffer de pixels à janela, sem GPU |

## Regras

- Nada de criptografia própria. A validação de certificados não pode ser desligada.
- Cada nova dependência precisa de justificativa neste diretório.
- Trocar um adaptador (por exemplo, um rasterizador de fontes próprio no lugar do `fontdue`)
  não pode exigir mudanças no motor.

## Consequências

- Testes do motor rodam sem rede nem fontes reais.
- No Linux, o TLS nativo usa OpenSSL (`libssl-dev`). Se isso virar problema, há a
  alternativa de `rustls`, mas ela exige compilador C por causa do `ring`/`aws-lc`.
