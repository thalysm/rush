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

## Onda 2 (depois da integração)

- WebGL 1/2 e composição por GPU (ADR novo: `wgpu` na borda).
- Ferramentas de desenvolvedor (inspetor de DOM, console, rede).
- Imprimir e salvar como PDF.
- Modo leitura, tradução, gerenciador de senhas pelo cofre do Windows.
- Comparação automática de capturas contra o Chrome.
