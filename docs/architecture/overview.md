# Arquitetura do Rush

## Princípios

1. **Motor próprio.** Parsing, DOM, CSS, cascata, layout e pintura são código do projeto.
2. **Dependências só nas bordas.** O núcleo (motor e regras do navegador) não tem
   dependências externas. Rede, fontes e janela entram por adaptadores que
   implementam portas (traits). Ver ADR 0002.
3. **Eficiência medida.** Com "Medições no rodapé da barra" ligado
   (Configurações > Desempenho), a barra lateral mostra nós do DOM, tempos de layout e
   de quadro e a memória da aba ativa. Toda otimização futura precisa de medição antes e depois.
4. **Nada de trabalho ocioso.** O laço de eventos dorme (`ControlFlow::Wait`); só se
   redesenha quando algo muda.

## Camadas (arquitetura limpa)

```text
                 ┌──────────────────────────────────────────────┐
  aplicação      │ apps/rush: janela, eventos, interface Zen    │
                 └───────┬───────────────┬──────────────┬───────┘
                         │               │              │
                 ┌───────▼──────┐ ┌──────▼──────┐ ┌─────▼──────┐
  adaptadores    │ rush-net     │ │ rush-text   │ │ winit +    │
  (bordas)       │ ureq + TLS SO│ │ fontdue     │ │ softbuffer │
                 │ rush-image   │ │             │ │            │
                 │ image        │ │             │ │            │
                 └───────┬──────┘ └──────┬──────┘ └────────────┘
            implementa   │ ResourceLoader│ TextMeasurer / GlyphSource
                         │ ImageDecoder  │
                 ┌───────▼───────────────▼──────────────────────┐
  núcleo         │ rush-engine (fachada)        rush-core       │
  (sem deps      │ rush-html → rush-dom         abas, histórico,│
   externas)     │ rush-css  → rush-style       barra de        │
                 │ rush-layout → rush-paint     endereço        │
                 │ rush-svg (SVG inline e em arquivos)          │
                 │ rush-font (WOFF/WOFF2, fontes variáveis)     │
                 │ rush-js (motor JavaScript)                   │
                 │ rush-gfx (primitivas e portas)               │
                 └──────────────────────────────────────────────┘
```

As setas de dependência apontam sempre para dentro: o motor não conhece rede,
fontes reais nem janela. Nos testes, um carregador falso e uma fonte
monoespaçada fictícia substituem os adaptadores.

## Pipeline de uma página

```text
URL ─► ResourceLoader.fetch ─► decode_text (BOM / charset)
    ─► rush_html::parse ─► Document (arena)
    ─► coleta <style> e <link rel=stylesheet> (baixados em paralelo, + @import)
    ─► rush_css::parse_stylesheet ─► Stylesheet[]
    ─► rush_style::compute_styles(viewport) ─► Styles
    ─► (depois de mostrar o texto) imagens: <img> e url() visíveis, até 8 em
       paralelo ─► ImageDecoder / rush_svg ─► Page.images (ADR 0007)
    ─► rush_layout::layout_with(viewport, TextMeasurer, imagens)
       ─► LayoutTree { display list, camada fixed, links }
    ─► rush_paint::Canvas::draw_list(escala, GlyphSource) ─► buffer da janela
```

- **Thread de carregamento**: busca, decodificação, parse de HTML e CSS. O
  resultado (`Page`, que é `Send`) volta à interface por `EventLoopProxy`.
  Falhas e panics viram uma página de erro, não derrubam o navegador. Em
  seguida a mesma thread busca as imagens e as entrega num segundo evento.
- **Thread de interface**: estilo, layout (em cache por tamanho de viewport) e pintura.

## Decisões de memória já aplicadas

| Onde | O que |
|---|---|
| DOM | arena contígua, `NodeId(u32)`, sem `Rc`/ponteiros por nó, textos adjacentes fundidos |
| Estilos | irmãos com estilo idêntico compartilham a mesma entrada |
| Estilos | subárvores com `display: none` não são estilizadas |
| Layout | fragmentos de texto contíguos com o mesmo estilo viram um só item |
| Abas | abas em segundo plano descartam o layout (guardam só o DOM e o CSS) |
| Fontes | só a face regular é carregada na inicialização; caches de glifos e avanços com limite |
| Pintura | desenha direto no buffer da janela, sem framebuffer intermediário; itens fora da tela são descartados |
| Rede | corpo na memória limitado a 32 MB (download não tem teto); TLS do sistema (sem uma segunda pilha TLS no binário) |
| Binário | release com LTO, `codegen-units = 1`, `strip` |

## Desempenho de seletores

As regras são indexadas pelo seletor mais à direita (id, primeira classe, tag ou
universal). Cada elemento testa só as regras dos baldes que podem casar com ele,
e o casamento é feito da direita para a esquerda.

## O que ainda falta para a arquitetura-alvo

- Separação em processos (navegador, conteúdo, rede) com sandbox: ADR 0005.
- Compositor por camadas e invalidação parcial (hoje a janela é redesenhada
  inteira quando algo muda): ADR 0006.
- Integração de JavaScript: ADR 0004.
