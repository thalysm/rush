# ADR 0002: Dependências externas só nas bordas, atrás de portas

- Status: aceito
- Data: 2026-12-05

## Decisão

O núcleo (`rush-gfx`, `rush-dom`, `rush-html`, `rush-css`, `rush-style`, `rush-layout`,
`rush-svg`, `rush-font`, `rush-paint`, `rush-engine`, `rush-core`, `rush-js`, `rush-ipc`) **não tem dependências externas**. O que fala com
o sistema operacional entra por adaptadores que implementam portas definidas no núcleo:

| Porta (núcleo) | Adaptador | Biblioteca | Licença | Por quê |
|---|---|---|---|---|
| `ResourceLoader` | `rush-net` | nenhuma para HTTP: HTTP/1.1, HTTP/2 (HPACK, controle de fluxo), WebSocket e o grupo de conexões são próprios sobre `std::net` (ADR 0012). `brotli-decompressor` 5.0 para `br` | MIT/Apache-2.0 (+BSD-3 no brotli) | o `ureq` saiu: não falava HTTP/2, não tinha prazo de travamento nem nova tentativa (a causa do pedido pendurado do atlastreino) e tentava os endereços em ordem. O decodificador de brotli é Rust puro, só a descompressão |
| (gzip, deflate) | `rush-net` | `flate2` 1.1 (backend `miniz_oxide`) | MIT/Apache-2.0 | `Content-Encoding: gzip`/`deflate` e o `permessage-deflate` do WebSocket. Rust puro |
| (compressão do PDF) | `rush-pdf` | `flate2` 1.1 (o mesmo da rede) | MIT/Apache-2.0 | só o `FlateDecode` dos fluxos do PDF. O escritor de PDF (objetos, xref, fontes CID em subconjunto com `ToUnicode`, sombreamentos, imagens, anotações, sumário) e o verificador estrutural dos testes são próprios |
| (TLS) | `rush-net` | `native-tls` 0.2 (recurso `alpn`) | MIT/Apache-2.0 | TLS e certificados do próprio SO (SChannel no Windows), agora direto, com ALPN para negociar `h2`. Não compila C no Windows/macOS e não embute uma segunda pilha TLS. O proxy do sistema é lido do registro por FFI mínima a `advapi32` (sem crate); o SHA-1 do aceite do WebSocket é próprio |
| (URL) | `rush-net` | `url` 2.5 | MIT/Apache-2.0 | implementação do padrão WHATWG URL |
| `TextMeasurer`, `GlyphSource` | `rush-text` | `fontdue` 0.9 | MIT/Apache-2.0/Zlib | rasterizador TrueType em Rust puro, sem C |
| (contornos das letras) | `rush-text` | `ttf-parser` (já vinha com o `fontdue`) | MIT/Apache-2.0 | os contornos que o texto dentro de SVG preenche e traça; o `fontdue` só entrega o bitmap |
| `ImageDecoder` | `rush-image` | `image` 0.25 (png, jpeg, gif, webp, bmp, ico; animações de GIF, WebP e APNG) | MIT/Apache-2.0 | decodificadores em Rust puro, sem C (ver ADR 0007) |
| alocador de memória | `apps/rush` | `mimalloc` 0.1 (e o `libmimalloc-sys` dele, para um ajuste) | MIT | ver ADR 0018 |
| janela/eventos | `apps/rush` | `winit` 0.30 | Apache-2.0 | janelas e entrada multiplataforma |
| apresentação | `apps/rush` | `softbuffer` 0.4 | MIT/Apache-2.0 | entrega um buffer de pixels à janela, sem GPU |
| processos e sandbox (ADR 0005) | `rush-sys` | `windows-sys` 0.61 (só no Windows) | MIT/Apache-2.0 | declarações cruas da API Win32 (token restrito, Job Object, atributos de criação de processo, canos, memória compartilhada; para a impressão, `EnumPrinters`, `DocumentProperties` e o documento GDI `StartDoc`/`StartPage`/`StretchDIBits`), geradas pela Microsoft, sem código próprio além das declarações. A mesma versão já vinha na árvore (`softbuffer`, `native-tls`): não aumenta o binário nem a compilação. O protocolo do IPC (`rush-ipc`) é próprio e sem dependências |
| `IntlHost` (idiomas e fusos) | `rush-webapi` | nenhuma nova: `icu.dll`, o ICU que o Windows 10 1903 em diante traz, por `LoadLibraryExW` nos mesmos `windows-sys` | sistema | os textos de centenas de idiomas (CLDR) pesariam dezenas de MB no executável; o Windows já os tem e os mantém. É API C do sistema, como a CNG. A DLL custa perto de 20 ms na primeira vez, então só carrega quando a página pede um idioma que o motor não sabe; `Date` e os fusos nunca a carregam: leem `zoneinfo64.res` e `windowsZones.res` direto |
| cofre e confirmação de identidade (ADR 0017) | `rush-sys` | os mesmos `windows-sys` e `windows`, com `Win32_Security_Credentials` e `Security_Credentials_UI` | MIT/Apache-2.0 | DPAPI, AES-GCM da CNG, área de transferência marcada e o pedido do Windows Hello. Só recursos a mais das mesmas versões |
| mídia do sistema e vídeo protegido | `rush-codec`, `rush-mfplayer` | `windows` 0.62 e `windows-core` 0.62 (só no Windows) | MIT/Apache-2.0 | Media Foundation (decodificadores do SO; no `rush-mfplayer`, o Media Engine com MSE nativo e o CDM PlayReady do sistema), Direct3D 11 e DirectComposition para pôr na janela o vídeo protegido, que só o compositor do SO lê. São as projeções COM geradas pela Microsoft; o `windows-core` é exigido pelo `#[implement]` (objetos de retorno, como os avisos do Media Engine). O DRM é do sistema: o Rush só repassa licenças e segmentos e nunca lê os quadros protegidos. O mesmo crate dá a voz do sistema (SAPI, `ISpVoice`) à leitura em voz alta do modo leitura |

O instalador (`rush-setup`) usa o mesmo `flate2` da rede para o pacote dentro do
executável, e o `rush-sys` usa o mesmo `windows`/`windows-core` acima para as interfaces COM
do Windows que a interface precisa implementar ou chamar (arrastar e soltar, lista de
atalhos, atalhos do menu Iniciar). Nenhum dos dois acrescenta versão nova à árvore.

## Regras

- Nada de criptografia própria. A validação de certificados não pode ser desligada.
- Cada nova dependência precisa de justificativa neste diretório.
- Trocar um adaptador (por exemplo, um rasterizador de fontes próprio no lugar do `fontdue`)
  não pode exigir mudanças no motor.

## Consequências

- Testes do motor rodam sem rede nem fontes reais.
- No Linux, o TLS nativo usa OpenSSL (`libssl-dev`). Se isso virar problema, há a
  alternativa de `rustls`, mas ela exige compilador C por causa do `ring`/`aws-lc`.
