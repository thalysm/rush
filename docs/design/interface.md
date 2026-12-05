# Design da interface

Inspirado na **filosofia** do Zen Browser (calma, foco no conteúdo, abas verticais),
com identidade própria. Não copia arte, ícones nem marca.

## Princípios

1. **O conteúdo é o protagonista.** A página fica num cartão de cantos arredondados
   (10 px), com 8 px de respiro, sobre um fundo escuro em degradê suave.
2. **Uma só barra.** Navegação, endereço e abas ficam na barra lateral esquerda
   (244 px). Não há barra de ferramentas no topo.
3. **Modo compacto** (`Ctrl B` ou o ícone da barra): a barra some e a página ocupa a
   janela. Ao encostar o mouse na borda esquerda, a barra aparece flutuando sobre a página.
4. **Pouco ruído.** Ícones são traços finos. O botão de fechar a aba só aparece na aba
   ativa ou sob o mouse. O campo de endereço mostra só o domínio até receber foco.
5. **Status discreto.** O destino de um link aparece numa pílula no canto do cartão. A barra
   de rolagem é fina e só aparece quando há o que rolar.

## Paleta (tema escuro)

| Uso | Cor |
|---|---|
| fundo (topo → base) | `#201d2b` → `#141319` |
| texto | `#ebe8f4` |
| texto secundário | `#9d99ae` |
| destaque | `#a58cf6` |
| hover / ativo | branco 5% / 11% |

## Próximos passos de design

- Tema claro seguindo o sistema.
- Espaços de trabalho (grupos de abas com cor própria) e abas fixadas no topo.
- Animações curtas (barra no modo compacto, troca de aba), sem custo quando paradas.
- Favicons reais (depende de decodificar imagens).
