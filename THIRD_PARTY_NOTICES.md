# Avisos de terceiros

O código do Rush é licenciado sob a Mozilla Public License 2.0 (veja
[LICENSE](LICENSE)). Este arquivo
lista o que **não** é do Rush e vem junto com o repositório ou com os binários,
com a licença de cada parte.

## Dados e arquivos incluídos no repositório

| O quê | Onde | Origem | Licença |
|---|---|---|---|
| Tabelas de propriedades Unicode (bidi, quebra de linha, grafemas, scripts, categorias, decomposições, emoji) | `crates/rush-unicode/src/tables.rs` | Gerado de dados do [ICU4X](https://github.com/unicode-org/icu4x) 2.4 | Unicode License v3 ([texto](licenses/Unicode-3.0.txt)) |
| Categorias do shaper índico | `crates/rush-unicode/src/tables.rs` | Gerado da tabela índica do [HarfBuzz](https://github.com/harfbuzz/harfbuzz) | Licença "Old MIT" do HarfBuzz ([COPYING](https://github.com/harfbuzz/harfbuzz/blob/main/COPYING)) |
| Tabelas Unicode do motor JS (Unicode 13.0.0) | `crates/rush-js/src/unicode/tables.rs` | Gerado do Unicode Character Database | Unicode License v3 ([texto](licenses/Unicode-3.0.txt)) |
| Propriedades Unicode de `\p{...}` (Unicode 17.0.0) | `crates/rush-js/src/unicode/props.{rs,bin}` | Gerado dos testes do [test262](https://github.com/tc39/test262), derivados do Unicode Character Database | Unicode License v3 ([texto](licenses/Unicode-3.0.txt)) |
| Arquivos de teste do Unicode (`GraphemeBreakTest.txt`, `LineBreakTest.txt`) | `crates/rush-unicode/tests/data/` | [unicode.org](https://www.unicode.org/Public/) | Unicode License v3 ([texto](licenses/Unicode-3.0.txt)) |
| Dicionário estático do Brotli (122 784 bytes) | `crates/rush-font/src/brotli_dict.bin` | [RFC 7932](https://www.rfc-editor.org/rfc/rfc7932), apêndice A; também distribuído pelo [google/brotli](https://github.com/google/brotli) | MIT (The Brotli Authors) |
| Fonte Geist (subconjunto latino, só para testes) | `crates/rush-font/tests/data/geist-latin.woff2` | [vercel/geist-font](https://github.com/vercel/geist-font) | SIL Open Font License 1.1 ([aviso](crates/rush-font/tests/data/LICENSE-fonts.txt)) |
| Lista compacta de sufixos públicos | `crates/rush-net/src/psl.rs` | Subconjunto de entradas da [Public Suffix List](https://publicsuffix.org/) | MPL-2.0 (a mesma licença do Rush) |

Os arquivos de mídia de teste (`crates/rush-media/tests/data/*.mp4`,
`crates/rush-codec/tests/data/clip.h264`) foram gerados pelo ffmpeg a partir de
fontes sintéticas (`testsrc2`, tons). Não contêm obras de terceiros.

O harness do test262 em `crates/rush-js/tests/test262/harness.js` foi
reescrito para o rush-js; os casos dessa pasta foram escritos para o projeto.
O test262 oficial (BSD-3-Clause, © Ecma International) não vem no
repositório: o runner `crates/rush-js/tools/t262.py` usa uma cópia baixada à parte.

## Baixado pelo navegador, fora do repositório

O bloqueador de anúncios (ADR 0014) baixa, só quando a pessoa o liga, listas de
filtros do endereço oficial de cada projeto: EasyList, EasyPrivacy, EasyList
Portuguese e Fanboy's Annoyance (GPLv3 ou CC BY-SA 3.0), uBlock filters (GPLv3)
e a lista de Peter Lowe (termos próprios). Elas não fazem parte do repositório
nem dos binários do Rush.

## Dependências (crates)

As dependências externas ficam nas bordas do motor (ADR 0002) e estão
fixadas em `Cargo.lock`. Quase todas são `MIT`, `Apache-2.0` ou ambas. Fora o
Symphonia (abaixo), as demais também são permissivas: `BSD-2-Clause`,
`BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0` e `Unlicense`.

O **[Symphonia](https://github.com/pdeljanov/Symphonia)** (decodificação de
áudio) também é MPL-2.0, como o próprio Rush. Quem distribuir binários deve
informar onde obter o código-fonte dele (o link acima basta).

Para gerar a lista completa, com o texto de cada licença, antes de publicar
um binário:

```powershell
cargo install cargo-about
```

```powershell
cargo about init
```

```powershell
cargo about generate about.hbs -o THIRD_PARTY_LICENSES.html
```

O `cargo about init` cria o `about.toml` (licenças aceitas) e o modelo
`about.hbs`. No `about.toml`, inclua na lista `accepted` todas as licenças
citadas acima.
