# ADR 0015: Leitor de PDF próprio

- Status: aceito
- Data: 2026-12-22

## Contexto

Um PDF aberto no Rush só era baixado. O formato é grande (estrutura, filtros,
cifra, cinco tipos de fonte, imagens, transparência) e o arquivo costuma vir de
quem não se conhece: leitores de PDF são alvo clássico de ataque.

## Decisão

### Motor (`rush-pdfview`, só crates do Rush)

- Estrutura: tabela clássica, fluxos de referência e de objetos, e varredura do
  arquivo quando a tabela está quebrada. Cada objeto só é lido quando usado.
- Filtros: Flate, LZW, ASCII85, ASCIIHex, RunLength, preditores, JPEG
  (sequencial e progressivo), JPEG 2000, CCITT G3/G4 e JBIG2 (aritmético).
- Fontes: Type 1, CFF, TrueType, Type 0 e Type 3; as 14 padrão e as não
  embutidas saem das fontes do sistema, com as larguras do arquivo.
- Desenho sobre o `Context2D` do `rush-canvas`, que já tinha recorte, modos de
  mistura e camadas (o `rush-paint` trabalha com display lists de página).
- Dois acessos chegam por portas: fontes do sistema (`Fonts`) e cifra
  (`Crypto`, feita pela CNG do Windows em `rush-sys::legacy_crypto`). Não há
  criptografia própria.

### Onde roda

No renderer isolado da aba. `apps/rush/src/renderer/pdf.rs` troca o documento
`application/pdf` pela página do leitor (`pages/pdf.html` e `pdf.js`, código
nosso, no endereço do arquivo) e entrega os bytes a uma thread. A página pede
páginas, texto e busca por um canal que termina no próprio processo; do PDF ela
só recebe pixels, números e texto simples. Ao navegador vai uma única mensagem,
`SavePdf`, que só aceita dados com assinatura de PDF e grava sempre como `.pdf`.

O texto fica em `<span>` invisíveis sobre a página, então seleção, cópia e
`Ctrl F` são os do navegador. A busca percorre o documento inteiro.

### Arquivo hostil

- Tetos para objetos, páginas, aninhamento, saída de filtros, pixels de imagem
  e de camadas; 20 s por página; um formulário ou padrão que se usa não entra
  de novo. Um pânico perde aquela página, não o leitor.
- `/Launch`, JavaScript, formulários e anexos do PDF não são executados. Links
  externos: só `http`, `https` e `mailto`.
- Testes com documentos cíclicos, gigantes e corrompidos; com
  `RUSH_PDF_CORPUS=pasta`, os mesmos estragos em arquivos de verdade.

## Consequências

- PDF maior que uma mensagem entre processos (cerca de 64 MB) vira download.
- Fora por ora: PDF dentro de `<iframe>`/`<embed>`, preencher formulários,
  JBIG2 com Huffman, fontes CJK não embutidas com CMap da Adobe, perfis ICC (a
  cor vai pelo número de componentes), CMYK exato e seleção de texto em pé.
- Imprimir usa as páginas do arquivo. Salvar só algumas delas não é possível.
