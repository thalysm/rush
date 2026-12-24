# Design da interface

Inspirado na **filosofia** do Zen Browser (calma, foco no conteúdo, abas verticais),
com identidade própria. Não copia arte, ícones nem marca.

## Princípios

1. **O conteúdo é o protagonista.** A página fica num cartão de cantos arredondados
   (10 px por padrão), com 8 px de respiro, sobre um fundo em degradê suave.
2. **Uma só barra.** Navegação, endereço e abas ficam na barra lateral (244 px e à
   esquerda por padrão; largura e lado nas configurações). Não há barra de
   ferramentas nem barra de título no topo: ver "Barra superior". O rodapé da barra tem configurações e downloads.
3. **Modo compacto** (`Ctrl B` ou o ícone da barra): a barra some e a página ocupa a
   janela. Ao encostar o mouse na borda do lado da barra, ela aparece flutuando sobre
   a página.
4. **Pouco ruído.** Ícones são traços finos. O botão de fechar a aba só aparece na aba
   ativa ou sob o mouse. O campo de endereço mostra só o domínio até receber foco.
5. **Status discreto.** O destino de um link aparece numa pílula no canto do cartão. A barra
   de rolagem é fina e só aparece quando há o que rolar.

## Barra superior

A janela não tem moldura nativa (Windows). Encostar o mouse no topo faz descer uma
faixa flutuante sobre a página; afastar o mouse a recolhe.

- Da esquerda para a direita: barra lateral, voltar, avançar e recarregar (só no modo
  compacto ou com `F11`), o domínio (o clique abre o campo de endereço) e os botões
  minimizar, maximizar e fechar. Fechar alcança o canto da janela.
- O fundo da faixa, o vazio da barra lateral e o respiro em volta do cartão arrastam a
  janela; clique duplo maximiza; botão direito na faixa abre o menu do sistema.
- As bordas redimensionam por 5 px, dentro do respiro de 8 px: não tomam nada da
  página. Parar no botão maximizar mostra os layouts do Windows 11
  (`crates/rush-sys/src/win/frame.rs`).
- Com a página em tela cheia a faixa não aparece.
- Configurações → Aparência → "Barra superior" volta para a barra do Windows
  (`appearance.top_bar`). Código: `apps/rush/src/app/topbar.rs`.

## Lista de abas

A lista rola sozinha dentro da barra: fixadas, abas e favoritos dividem o
espaço entre o endereço e o rodapé, e nada cobre o rodapé. Trocar de aba
sempre traz a ativa para a vista; arrastar até a borda rola. Aba adormecida
(sem processo, recarrega ao voltar) aparece apagada. As medições do rodapé
vêm desligadas (Configurações → Desempenho).

## Nova aba

`about:home` tem a busca, os atalhos e "Continuar de onde parei", nas cores do
tema da janela. O foco continua na barra de endereço. Os atalhos são os
fixados pela pessoa, na ordem dela, e depois os sites mais visitados (visita
recente vale mais), com o ícone guardado no perfil. Arrastar reordena e fixa;
o menu de cada um fixa, edita, move e remove, com "Desfazer". Site removido
não volta sozinho. Nada é pedido à rede, e a janela privada tem outra página,
sem histórico nem script.

A página vem pronta do navegador (`newtab.rs`) e aparece antes de o script
dela entrar (`renderer/late.rs`), para abrir tão rápido quanto uma página
parada. As escolhas ficam em `newtab.json`, no perfil.

## Janelas, menu e avisos

- A janela privada é outro processo, com os dados só na memória. O sinal é o fundo
  violeta e o selo "PRIVADO", também na barra superior.
- Os três pontos no rodapé da barra lateral (`Alt F`) abrem o menu com tudo o que não
  tem botão próprio, cada item com o seu atalho.
- A busca de abas (`Ctrl Shift A`) é uma caixa no meio da janela, com as abas de todas
  as janelas; as usadas há pouco primeiro.
- Na lista da barra de endereço, a primeira linha é sempre o que o Enter faz. Uma aba já
  aberta mostra "Ir para a aba" em vez de abrir outra.
- Um endereço que imita outro (`аpple.com` com letras cirílicas) aparece em `xn--`, em
  âmbar, com o motivo no painel do site.
- Perguntas sobre a página (não responde) ficam no meio, no alto do cartão; a oferta de
  restaurar depois de uma queda, no canto, sem atrapalhar.

## Logo

Um pássaro rompendo as ondas de Mach. `rush-logo.svg` vale de 40 px para cima;
`rush-logo-pequeno.svg` (uma onda só, vãos maiores) até 32 px, na barra lateral e nos
ícones; `apps/rush/rush.ico` junta os dois. Os três saem de `python tools/logo.py`:
mude o desenho lá, não nos arquivos gerados. O logo mantém as cores próprias em
qualquer tema.

## Captura de tela

`Ctrl Shift S`, o ícone do rodapé, o menu principal ou o menu da página. Código:
`apps/rush/src/app/shot.rs` e `renderer/shot.rs`.

- A página congela e escurece. O elemento sob o mouse fica aceso; um clique o
  escolhe, arrastar faz uma área livre. No alto, "Página inteira" e "Área visível".
- A seleção tem 8 alças, o tamanho em px ao lado e a barra Cancelar, Copiar e
  Baixar. Setas movem 1 px (com `Shift`, 10 px); `Ctrl` + setas redimensionam;
  `Esc` cancela e `Enter` copia. Arrastar até a borda rola a página.
- Página inteira e área visível mostram a prévia antes. A página inteira é rasterizada
  de novo, com imagens preguiçosas carregadas e elementos `fixed`/`sticky` uma vez só.
- Vídeo protegido por DRM sai preto: o sistema não entrega esses pixels.
- Durante a captura a faixa do topo não desce.

## Senhas e endereços

Código: `apps/rush/src/app/fill.rs`, `pages/passwords.*` e `pages/import.js`.

- O menu do campo fica colado nele, com a largura dele (mínimo e máximo próprios). Cada
  linha diz o que vai entrar ("Preenche usuário e senha"). Setas e `Enter` escolhem,
  `Esc` fecha, digitar fecha. A primeira linha não vem marcada: `Enter` continua sendo
  da página.
- A oferta de salvar é um cartão no alto à direita, por cima da página, que não rouba o
  foco. `F6` leva o teclado até ela.
- Gerenciar é uma página (`about:passwords`), não um painel: lista, busca e janelinhas
  de edição.
- O assistente de importação é o mesmo em Configurações e nas boas-vindas: escolher,
  ver o que entra, confirmar, desfazer.

## Ferramentas de desenvolvedor

`F12`, encaixadas à direita ou embaixo. Código: `apps/rush/src/app/devtools.rs`,
`renderer/devtools.rs` e `pages/devtools*`.

- Abas que não cabem vão para o menu "»".
- Elementos: `Ctrl F` busca por texto, seletor CSS ou XPath; o menu do nó copia,
  edita como HTML, esconde e força `:hover`, `:active` e `:focus`; a marca "grid" ou
  "flex" ao lado do nó liga o realce do contêiner.
- Fontes: scripts e folhas da página. Clique no número da linha põe um ponto de
  parada (botão direito: condição). `F8` continua ou pausa, `F10` avança, `F11`
  entra, `Shift F11` sai; dois cliques num valor o trocam; o console avalia no
  quadro escolhido. O depurador vale para o que carregar depois de ligado.
- Tela responsiva: o botão ao lado do seletor, ou `Ctrl Shift M` com o teclado no painel
  (fora dele o atalho é "silenciar aba"). Telas prontas, tamanho livre pelas alças,
  girar, DPR e toque.

## Ícones e movimento

- Ícones próprios (`apps/rush/src/icons.rs`), desenhados com caminhos numa grade de
  24×24, em dois tons: miolo suave (a tinta a 14%, que puxa para a cor de destaque no
  hover) e contorno de 1,4–1,7 px lógicos, junções e pontas redondas, alinhados à grade de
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
