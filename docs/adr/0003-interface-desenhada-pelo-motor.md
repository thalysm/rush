# ADR 0003: Interface desenhada pelo próprio rasterizador (sem Slint nem egui)

- Status: aceito
- Data: 2026-12-05

## Contexto

O plano sugeria comparar Slint e egui. Os dois são bons, mas:

- egui redesenha em modo imediato e é pensado para GPU. Isso adiciona `wgpu`/`glow`
  e dezenas de MB de memória de driver só para a moldura.
- Slint traz compilador de linguagem própria, runtime e licenciamento a avaliar.
- A interface desejada (filosofia Zen) é mínima: barra lateral, abas, um campo e ícones.

## Decisão

A interface é desenhada pelo `rush-paint`, o mesmo rasterizador das páginas,
direto no buffer da janela (`softbuffer`). Ícones são vetores simples (traços
antisserrilhados), e o texto usa o mesmo adaptador de fontes.

## Consequências

- Binário e memória menores, aparência idêntica em todos os sistemas.
- Acessibilidade (leitores de tela) não vem de graça: precisa de integração
  com AccessKit no roadmap.
- Campos de texto, seleção e área de transferência precisam ser implementados
  à mão (hoje há edição básica e sem colar).
