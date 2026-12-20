# Design da interface

Inspirado na **filosofia** do Zen Browser (calma, foco no conteúdo, abas verticais),
com identidade própria. Não copia arte, ícones nem marca.

## Princípios

1. **O conteúdo é o protagonista.** A página fica num cartão de cantos arredondados
   (10 px por padrão), com 8 px de respiro, sobre um fundo em degradê suave.
2. **Uma só barra.** Navegação, endereço e abas ficam na barra lateral (244 px e à
   esquerda por padrão; largura e lado nas configurações). Não há barra de
   ferramentas no topo. O rodapé da barra tem configurações e downloads.
3. **Modo compacto** (`Ctrl B` ou o ícone da barra): a barra some e a página ocupa a
   janela. Ao encostar o mouse na borda do lado da barra, ela aparece flutuando sobre
   a página.
4. **Pouco ruído.** Ícones são traços finos. O botão de fechar a aba só aparece na aba
   ativa ou sob o mouse. O campo de endereço mostra só o domínio até receber foco.
5. **Status discreto.** O destino de um link aparece numa pílula no canto do cartão. A barra
   de rolagem é fina e só aparece quando há o que rolar.

## Ícones e movimento

- Ícones próprios (`apps/rush/src/icons.rs`), desenhados com caminhos numa grade de
  24×24: traço de 1,5–1,8 px lógicos, junções e pontas redondas, alinhados à grade de
  px (nítidos em 1×, 1,25×, 1,5× e 2×). `rush --icon-sheet <prefixo>` gera a folha.
- Cada botão tem um animador com molas: hover, "afundar" ao clicar (escala 0,92 que
  volta com quique) e um efeito próprio — recarregar gira e vira "parar" enquanto
  carrega, a estrela faz "pop" com partículas, a engrenagem gira, o sino balança, o
  download deixa a seta cair e mostra o anel de progresso.
- Abas entram crescendo e saem encolhendo; o destaque da aba ativa desliza; no modo
  compacto o cartão e a barra deslizam juntos (`apps/rush/src/hud.rs`).
- Atalhos de teclado (remapeáveis em `about:settings`) afundam o botão equivalente.
- Parado, nada pede quadro. Movimento reduzido (configurações → Aparência, ou
  `RUSH_REDUCED_MOTION=1`; vale na hora) tira os enfeites; o anel de carregamento
  continua.
- Cores do tema em uso (`apps/rush/src/theme.rs`): a pílula de hover usa a tinta do
  tema (branco no escuro, preto no claro), então os ícones funcionam nos dois.

## Paleta (tema escuro padrão)

| Uso | Cor |
|---|---|
| fundo (topo → base) | `#201d2b` → `#141319` |
| texto | `#ebe8f4` |
| texto secundário | `#9d99ae` |
| destaque | `#a58cf6` |
| hover / ativo | branco 5% / 11% |

## Próximos passos de design

- Espaços de trabalho (grupos de abas com cor própria) e abas fixadas no topo.
- Favicons reais (depende de decodificar imagens).
