# ADR 0001: Motor de renderização próprio, sem Servo, Blink, Gecko ou WebView

- Status: aceito
- Data: 2026-12-05

## Contexto

O plano pede um navegador independente, compacto e econômico em memória. As opções avaliadas:

1. Embutir WebView2, CEF ou Electron: descartado pelo próprio plano, já que o motor não seria nosso.
2. Usar o Servo como fundação: é um motor completo em Rust, mas grande (SpiderMonkey,
   WebRender, dezenas de crates e um tempo de build longo). Adotá-lo significaria herdar
   o tamanho e a arquitetura de outro projeto. Além disso, não poderíamos dizer que o motor é nosso.
3. Escrever o motor do zero, de forma progressiva.

## Decisão

Opção 3. HTML, DOM, CSS, cascata, layout e pintura são escritos no projeto. O Servo e
os navegadores maduros são **referência de estudo**, não dependência.

## Consequências

- Total controle de memória e de tamanho do binário.
- Compatibilidade cresce aos poucos e precisa ser medida (WPT no roadmap). Não
  afirmamos suporte a nada que não tenha teste.
- O parser HTML ainda é uma versão reduzida dos "insertion modes" da especificação.
  Vai convergir para a especificação guiado por testes.
