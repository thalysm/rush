# Plano — do protótipo ao navegador completo

Levantamento de 2026-12-20 sobre o commit `2e011c6`. O Rush já abre sites
reais (React, Next.js, Tailwind), tem abas verticais, rede própria com HTTP/2,
mídia por Symphonia/Media Foundation, MSE e 120 Hz na rolagem. Este documento
lista o que falta para ele ser um navegador de uso diário e como o trabalho
foi dividido.

## Lacunas encontradas

| Área | Hoje | Falta |
|---|---|---|
| Interface | ícones de traço fixos em `ui.rs`, tema em `const THEME` | biblioteca de ícones vetoriais animados, tema em tempo de execução, animações de abas e painéis |
| Personalização | nenhuma tela de configurações | `about:settings`, `settings.json`, tema claro/escuro/sistema, cor de destaque, fundo, densidade, lado da barra, buscador, página inicial, restaurar sessão, privacidade, atalhos, primeira execução (`about:welcome`) |
| Recursos de navegador | histórico em `history.jsonl`, estrela de favorito, downloads sem painel | `about:history`, `about:bookmarks`, `about:downloads` e painel com progresso, abas fixadas, arrastar abas, menu da aba, silenciar aba, espaços de trabalho, bloqueio de pop-ups, painel de informações do site, avisos de certificado |
| DRM | `setMediaKeys` vazio no `prelude.js` | EME completo, caixas de criptografia no demux (`pssh`, `tenc`, `senc`, `sinf`), CDM Clear Key, PlayReady pelo Media Foundation com saída protegida em sobreposição DirectComposition |
| WebAssembly | inexistente | decodificador, validador, interpretador rápido e a API JS `WebAssembly.*` |
| Plataforma web | IndexedDB só em memória, sem Service Worker | IndexedDB persistente, Service Worker com Cache API, Notifications, Permissions, Fullscreen, Media Session, Wake Lock, Clipboard assíncrono |
| Desempenho | 74% do test262, ~68 MB de heap JS no tikritica | carregamento até o primeiro quadro e interatividade medidos e reduzidos, menos alocação no parser, caches inline, GC com pausas curtas |

## Sobre DRM e Netflix

- **Clear Key** (`org.w3.clearkey`) é aberto e entra inteiro no Rush. A
  decifragem AES usa a CNG do Windows (BCrypt), não criptografia própria.
- **PlayReady** vem com o Windows e é exposto pelo Media Foundation
  (`IMFContentDecryptionModuleFactory`, o mesmo caminho do Edge). Os quadros
  decifrados nunca chegam à memória do Rush: o vídeo é composto numa
  superfície DirectComposition sobreposta ao elemento `<video>`. É o caminho
  viável para Netflix, Prime Video e Disney+ no Windows.
- **Widevine** exige contrato com o Google e assinatura VMP do executável.
  O Rush terá o ponto de encaixe do CDM, desligado, e só carregará um módulo
  licenciado para ele. Não usamos a DLL do Chrome.
- Cada serviço decide se aceita um navegador novo. O Rush continua se
  apresentando como Rush; não falsificamos User-Agent para entrar.

## Divisão em frentes (onda 1)

Cada frente roda num subagente em worktree próprio e devolve um branch.

1. **Ícones e HUD** — `apps/rush/src/icons.rs`, `ui.rs`: ícones vetoriais com
   molas e easing, custo zero quando parados.
2. **Configurações** — `apps/rush/src/settings.rs`, `about:settings`,
   `about:welcome`, tema em tempo de execução, regras aplicadas à rede.
3. **Recursos de navegador** — páginas de histórico, favoritos e downloads,
   painel de downloads, abas fixadas e arrastáveis, permissões, pop-ups.
4. **EME e Clear Key** — `crates/rush-cdm`, caixas `cenc`/`cbcs` no
   `rush-media`, API EME no `rush-webapi`, decifragem no `mse_player`.
5. **PlayReady** — Media Engine do Media Foundation com MSE e CDM nativos,
   sobreposição DirectComposition no `apps/rush`.
6. **WebAssembly** — `crates/rush-wasm` e a ponte com o `rush-js`.
7. **Desempenho** — perfis de carga nos sites-alvo e correção dos gargalos
   no JS, estilo, layout e pintura.
8. **Plataforma web** — IndexedDB persistente, Service Worker, Notifications,
   Permissions, Fullscreen, Media Session.

## Situação em 2026-12-21

A onda 1 está integrada no `main`, junto com WebGL 1/2 (rasterizado na CPU),
a segunda rodada de recursos de navegador e as ferramentas de desenvolvedor
(F12). A tabela de lacunas acima descreve o ponto de partida, não o de hoje.
Dos serviços comerciais com DRM, só a Netflix foi testada com conta (abaixo).

### Netflix sem login (2026-12-21)

- A home e a página de um título abrem. O login mostra "Algo deu errado"
  porque falta a interface `FileList` (em correção na frente de JS).
- O PlayReady do Windows responde no Rush: `com.microsoft.playready.recommendation`
  e `.recommendation.3000` são aceitos com H.264, HEVC e AV1, em 2000 e 3000.
- A Netflix, porém, só pediu `com.widevine.alpha` ao Rush (três vezes na
  página do título, sem login; `RUSH_EME_LOG=1` mostra cada pedido). Sem
  Widevine licenciado, ou sem a Netflix oferecer PlayReady ao Rush, o vídeo
  não toca. Trocar o User-Agent para parecer o Edge está fora de questão.
- Com a conta da pessoa (2026-12-22): o login entra e o título abre, mas o
  player também só pede `com.widevine.alpha` (três vezes) e para com
  "Unsupported keySystem"; na tela fica o anel de carregamento.

### Varredura de sites

`tools/varredura.py` abre 53 sites no Rush e no Edge e junta as capturas. A
primeira rodada, sobre o `e3a9cc8`, gerou captura em 52; o Bing estourou os
90 s. O número mede só se saiu imagem: vários desses sites aparecem quebrados
ou em branco. Causas principais:

- JS: `super()` em construtor derivado (Twitch, Maps, GitLab), `let` como
  identificador (Spotify), `\p{Script=…}` (GitHub), `assignedElements` (MDN),
  interfaces SVG ausentes (Svelte, Vue), script `blob:` (Bing).
- Layout e pintura: grid do Guardian, tamanho de SVG no Magalu, fontes de
  ícone como quadrados vazios, máscaras e SVG como blocos pretos.
- Verificação contra robôs em parte dos sites (Amazon, Booking, NYTimes,
  Reddit, iFood, Stack Overflow, W3C). O Rush não tenta contornar isso.

## Onda 2 (em andamento)

1. **Correções de JS e APIs web** a partir da varredura.
2. **Correções de layout e pintura** a partir da varredura.
3. **Captura de tela e inspetor**: área, elemento, página visível ou inteira;
   depurador, tela responsiva, edição de armazenamento.
4. **Janelas e Windows**: várias janelas, janela privada, instância única,
   registro como navegador, instalador, recuperação de sessão.
5. **Bloqueador, modo leitura e leitor de PDF.**
6. **Imprimir e salvar como PDF.**
7. **Desempenho 2**: CPU de páginas paradas com animação.

## Onda 3 (na fila)

- ~~Gerenciador de senhas, preenchimento e importação de outros navegadores~~: feito
  ([ADR 0017](adr/0017-cofre-de-senhas.md)). Faltam cartões e o preenchimento em `iframe`.
- Acessibilidade (UI Automation), corretor ortográfico do Windows, tradução.
- Geolocalização, câmera e microfone reais; WebRTC; Web Audio.
- Composição e WebGL por GPU (precisa de ADR), HTTP/3, extensões.
- Atualização automática assinada.
